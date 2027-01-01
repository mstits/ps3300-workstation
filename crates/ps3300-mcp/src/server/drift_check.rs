//! Explicit one-shot reference checks. No unattended notes, permanent writes or EQ retuning.
use super::*;
use ps3300_core::{
    cc::panel::SG_FINE,
    codec::{cc_to_bipolar, cc_to_ten_bit},
    hardware::{CcTarget, HardwarePatch},
    save_jail::{SaveJail, write_replacing},
};
use ps3300_midi::operation::Operation;
use std::sync::Weak;

const KEYS: [u8; 3] = [60, 67, 72];
type Readings = [[f32; 3]; 3];
fn cents(cc: u8) -> f32 {
    cc_to_bipolar(cc, 100.)
}
fn fine(p: &HardwarePatch) -> [u8; 3] {
    std::array::from_fn(|i| p.panels[i][SG_FINE as usize])
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Point {
    minute: f32,
    // C4, G4, C5 per panel in sounding octaves, relative to the expected pitch.
    readings: Readings,
    before: [u8; 3],
    natural: [f32; 3],
    spread: [f32; 3],
}

fn estimate_drift(
    base: &Point,
    minute: f32,
    readings: Readings,
    before: [u8; 3],
) -> Result<Point, String> {
    let mut point = Point {
        minute,
        readings,
        before,
        natural: [0.; 3],
        spread: [0.; 3],
    };
    for p in 0..3 {
        let mut changes: [f32; 3] = std::array::from_fn(|k| readings[p][k] - base.readings[p][k]);
        if changes.iter().any(|v| !v.is_finite() || v.abs() > 50.) {
            return Err(
                "Unreliable pitch change. Check the sound and start a new reference.".into(),
            );
        }
        changes.sort_by(f32::total_cmp);
        point.natural[p] = changes[1] - (cents(before[p]) - cents(base.before[p]));
        point.spread[p] = changes[2] - changes[0];
    }
    Ok(point)
}

// Require two independent checks with the same sign. Estimate absolute drift
// from the original sound, removing any FINE step already sent by this session.
fn correction(base: &Point, previous: &Point, now: &Point) -> Result<[u8; 3], String> {
    if now.minute - previous.minute < 1. || previous.minute - base.minute < 1. {
        return Err("Wait at least one minute between the three checks.".into());
    }
    let mut out = now.before;
    for (i, next) in out.iter_mut().enumerate() {
        let d = now.natural[i];
        let last = previous.natural[i];
        if now.spread[i] > 1.5 || previous.spread[i] > 1.5 || d.abs() > 6. || last.abs() > 6. {
            return Err("Keys disagree or drift exceeds 6 cents. No panel was adjusted.".into());
        }
        let center = cents(base.before[i]);
        let residual = d + cents(*next) - center;
        if residual.abs() < 1.1 || (last + cents(*next) - center) * residual <= 0. {
            continue;
        }
        // Even when both checks agree, move at most one CC this time.
        let candidate = if residual > 0. {
            next.saturating_sub(1)
        } else {
            next.saturating_add(1).min(127)
        };
        let step = cents(candidate) - center;
        if step.abs() <= 6.
            && (d + step).abs() < residual.abs()
            && (last + step).abs() < (last + cents(*next) - center).abs()
        {
            *next = candidate;
        }
    }
    Ok(out)
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Cycle {
    started: u64,
    known_start: bool,
    device: String,
    channel: u16,
    patch: HardwarePatch,
    points: Vec<Point>,
}

/// Live references expire on reconnect, a route change, PANIC or a patch edit.
/// An archive may inform predictions but can never authorize an edit.
#[derive(Clone)]
pub struct Reference {
    cycle: Cycle,
    expected: HardwarePatch,
    route: u64,
    panics: u64,
    input: Weak<HubInput>,
    began: Instant,
    initial_minutes: f32,
    pub report: String,
}

pub struct Check {
    server: Ps3300McpServer,
    reference: Reference,
    input: Arc<HubInput>,
    strikes: [u64; 16],
    op: Operation,
    adjust: bool,
}

impl Check {
    pub fn prepare(
        server: &Ps3300McpServer,
        old: Option<&Reference>,
        minutes: Option<f32>,
        adjust: bool,
    ) -> Result<Self, String> {
        let s = server.new_session();
        let e = s.engine();
        let input = s
            .hub()
            .input(Role::Synth)
            .ok_or("Choose the Synth audio input in Settings.")?;
        let patch = e.live_patch();
        let first = minutes.unwrap_or(0.);
        if !(0. ..=1440.).contains(&first) {
            return Err("Check the power-on time.".into());
        }
        let reference = old.cloned().unwrap_or_else(|| Reference {
            cycle: Cycle {
                started: crate::clock::unix_ms(),
                known_start: minutes.is_some(),
                device: input.device.clone(),
                channel: input.channel,
                patch: patch.clone(),
                points: Vec::new(),
            },
            expected: patch,
            route: e.route_generation(),
            panics: e.panic_count(),
            input: Arc::downgrade(&input),
            began: Instant::now(),
            initial_minutes: first,
            report: String::new(),
        });
        if reference.cycle.points.len() >= 60
            || reference.began.elapsed() > Duration::from_secs(3 * 3600)
        {
            return Err("This reference expired. Start a new session.".into());
        }
        if adjust && reference.cycle.points.len() < 2 {
            return Err("Capture two references first.".into());
        }
        let op = Operation::new(reference.panics);
        op.bind_route(reference.route);
        let strikes = e.status().keyboard_notes_seen.note_ons;
        let check = Self {
            server: s,
            reference,
            input,
            strikes,
            op,
            adjust,
        };
        check.valid(true)?;
        Ok(check)
    }

    fn valid(&self, quiet: bool) -> Result<(), String> {
        let e = self.server.engine();
        let status = e.status();
        let r = &self.reference;
        Operation::check(e)?;
        if e.route_generation() != r.route
            || e.panic_count() != r.panics
            || !status.on_hardware()
            || !status.mode_detected
            || !status.layout.multi_channel
            || !status.capabilities.as_ref().is_some_and(|x| x.is_ps3300)
            || e.program_change_pending().is_some()
        {
            return Err("Check the PS-3300 connection and MIDI mode. Reset the reference after PANIC or reconnect.".into());
        }
        if e.live_patch() != r.expected || !e.read(|s| s.limiter.speaker_saver) {
            return Err("The patch changed or Speaker saver is off. Start a new reference.".into());
        }
        if !status.held_notes.is_empty()
            || !status.keyboard_notes_seen.held.is_empty()
            || status.keyboard_notes_seen.note_ons != self.strikes
            || status.midi_playback.is_some()
            || status.trajectory.is_some()
            || e.policy_status().is_some()
            || (quiet
                && status
                    .audition
                    .is_some_and(|a| a.until_ms > crate::clock::unix_ms()))
        {
            return Err("Release all keys and stop Stage and playback before measuring.".into());
        }
        let hub = self.server.hub();
        if hub.call_output().is_some() && !hub.call_private() {
            return Err("Mute PS-3300 Call first.".into());
        }
        if !self.input.is_live()
            || !Weak::ptr_eq(&r.input, &Arc::downgrade(&self.input))
            || !hub
                .input(Role::Synth)
                .is_some_and(|i| Arc::ptr_eq(&i, &self.input))
        {
            return Err(
                "Synth input changed or stopped. Check Settings and reset the reference.".into(),
            );
        }
        if quiet
            && self
                .input
                .checked_level(0.2)?
                .is_none_or(|x| !x.is_finite() || x > -40.)
        {
            return Err("Wait until the synth input is quiet, below −40 dBFS.".into());
        }
        let image = e
            .image_on_synth()
            .ok_or("Wait for the edit buffer to be read.")?;
        for (i, cc) in fine(&r.expected).into_iter().enumerate() {
            if image.ten_bit(CcTarget::Panel(i as u8), SG_FINE) != Some(cc_to_ten_bit(cc)) {
                return Err(
                    "FINE differs from the editable setting. Preserving the high-resolution value."
                        .into(),
                );
            }
        }
        Ok(())
    }
    pub async fn run(self) -> Result<Reference, String> {
        Operation::scope(Some(self.op.clone()), self.capture()).await
    }

    async fn capture(mut self) -> Result<Reference, String> {
        self.valid(true)?;
        let s = &self.server;
        let e = s.engine();
        let _slot = e
            .try_lock_slot_write()
            .ok_or("Finish the program write first.")?;
        let record = s.admit(Use::Record(Duration::from_secs(10)))?;
        s.admit_more_takes(&record, Duration::from_secs(10), 2)?;
        let taking = Taking::begin();
        let active = taking.0.clone();
        let policy = GuardPolicy {
            ceiling_dbfs: -10.,
            hold_ms: 100,
        };
        let label = "Warm-up reference";
        let guard = s.guard_sound_on(self.input.clone(), policy, label, move || {
            active.load(Ordering::SeqCst)
        });
        if guard["watching"] != true {
            return Err("The level guard could not start.".into());
        }
        let mut data = [[0.; 3]; 3];
        let minute =
            self.reference.initial_minutes + self.reference.began.elapsed().as_secs_f32() / 60.;
        for (i, row) in data.iter_mut().enumerate() {
            self.valid(true)?;
            s.principal().check().map_err(|e| e.to_string())?;
            let notes = KEYS.map(|key| measure::PlannedNote {
                key,
                hold_ms: 1800,
                expect_cents: 0.,
                with_keys: Vec::new(),
            });
            let opts = measure::TakeOptions {
                gap_ms: 1200,
                panel: Some(i as u8),
                offset_semitones: None,
                device: Some(self.input.device.clone()),
                channel: self.input.channel,
                save_wav: None,
            };
            let take = measure::run_since(
                e.clone(),
                s.hub().clone(),
                Vec::from(notes),
                opts,
                self.reference.panics,
            );
            let watched = s.guarding_its_input(policy, label, take);
            tokio::pin!(watched);
            let take = loop {
                tokio::select! {
                    result=&mut watched=>break result.0?,
                    _=tokio::time::sleep(Duration::from_millis(50))=>{
                        if let Err(reason)=self.valid(false).and_then(|_|s.principal().check().map_err(|e|e.to_string())){
                            self.op.stop_with_reason(&reason);
                            let _=watched.await;
                            return Err(reason)
                        }
                    }
                }
            };
            if take.device != self.input.device
                || take.sample_rate != self.input.sample_rate
                || take.notes.len() != 3
            {
                return Err("Input changed during the take.".into());
            }
            for (k, (note, a)) in take.notes.iter().enumerate() {
                if *note != KEYS[k]
                    || a.verdict != "ok"
                    || !a.level_dbfs.is_some_and(|v| (-60. ..-10.).contains(&v))
                {
                    return Err(format!(
                        "{} key {note} failed pitch or level checks. Nothing adjusted.",
                        PANEL_NAMES[i]
                    ));
                }
                row[k] = a
                    .cents_off_exact
                    .or(a.cents_off)
                    .filter(|v| v.is_finite() && v.abs() < 100.)
                    .ok_or("Pitch was unclear.")?;
            }
        }
        drop(taking);
        self.valid(true)?;
        let before = fine(&self.reference.expected);
        let points = &self.reference.cycle.points;
        let point = match points.first() {
            None => Point {
                minute,
                readings: data,
                before,
                natural: [0.; 3],
                spread: [0.; 3],
            },
            Some(base) => estimate_drift(base, minute, data, before)?,
        };
        let proposal = if self.adjust {
            correction(&points[0], points.last().unwrap(), &point)
        } else {
            Ok(before)
        };
        let mut cycle = self.reference.cycle.clone();
        cycle.points.push(point.clone());
        let dir = s
            .atlas()
            .dir()
            .ok_or("No local atlas directory.")?
            .to_owned();
        let saved = cycle.clone();
        let prediction = crate::jobs::blocking(move || archive(&dir, &saved))
            .await
            .map_err(|_| "Local save interrupted.")??;
        self.valid(true)?;
        s.principal().check().map_err(|e| e.to_string())?;
        let mut decision = "Measured only.".to_string();
        if let Err(reason) = &proposal {
            decision = reason.clone()
        }
        if let Ok(next) = proposal
            && self.adjust
        {
            decision = "Within the correction limits. No change needed.".into();
            if before != next {
                let expected = &self.reference.expected;
                e.write(|st| -> Result<(), String> {
                    Operation::check(e)?;
                    if &st.live_patch != expected || !st.limiter.speaker_saver || st.run_going() {
                        return Err("The patch changed. Adjustment cancelled.".into());
                    }
                    apply_fine(st, next)
                })?;
                for (panel, v) in self.reference.expected.panels.iter_mut().zip(next) {
                    panel[SG_FINE as usize] = v;
                }
                decision = format!(
                    "FINE changed from {before:?} to {next:?}. Undo restores the prior values."
                );
            }
        }
        let [l, c, r] = point.natural;
        self.reference.report = format!(
            "Check {} at {minute:.1} min\nLEFT {l:+.1}   CENTER {c:+.1}   RIGHT {r:+.1} ct\n{decision}\n{prediction}",
            cycle.points.len()
        );
        self.reference.cycle = cycle;
        Ok(self.reference)
    }
}

fn forecast(cycles: &[Cycle], current: &Cycle) -> String {
    let Some(now) = current.points.last() else {
        return String::new();
    };
    if !current.known_start || current.points[0].minute > 5. {
        return "Session time only. A cold reference needs a known start within 5 minutes.".into();
    }
    let mut matches = Vec::new();
    // Resetting the reference during a power cycle must not train the model twice.
    let mut newest = current.started;
    let mut ordered: Vec<_> = cycles.iter().collect();
    ordered.sort_by_key(|c| std::cmp::Reverse(c.started));
    for past in ordered {
        if !past.known_start
            || newest.saturating_sub(past.started) < 3 * 3600 * 1000
            || past.device != current.device
            || past.channel != current.channel
            || past.patch != current.patch
            || past.points.is_empty()
            || past.points[0].minute > 5.
            || (past.points[0].minute - current.points[0].minute).abs() > 2.
        {
            continue;
        }
        if let Some(p) = past
            .points
            .iter()
            .skip(1)
            .filter(|p| (p.minute - now.minute).abs() <= 2. && p.spread.iter().all(|v| *v <= 1.5))
            .min_by(|a, b| {
                (a.minute - now.minute)
                    .abs()
                    .total_cmp(&(b.minute - now.minute).abs())
            })
        {
            newest = past.started;
            matches.push(p.natural);
        }
    }
    let n = matches.len();
    if n < 3 {
        return format!("Comparable earlier starts at this minute: {n}/3. Predictions stay off.");
    }
    let [a, b, c]: [f32; 3] = std::array::from_fn(|i| {
        matches.sort_by(|a, b| a[i].total_cmp(&b[i]));
        (matches[(n - 1) / 2][i] + matches[n / 2][i]) / 2.
    });
    format!(
        "Earlier starts ({n}) predicted {a:+.1}, {b:+.1}, {c:+.1} ct here. For comparison only."
    )
}

// A separate archive avoids mixing 3-key references with 12-key calibration logs.
fn archive(dir: &std::path::Path, cycle: &Cycle) -> Result<String, String> {
    let jail = SaveJail::new("warm-up", Some(dir.to_owned()), Vec::new()).require_extension("json");
    let file = jail.resolve("warmup-v1.json").map_err(|e| e.0)?;
    let mut cycles: Vec<Cycle> = match file.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= 4_194_304 => {
            let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
            serde_json::from_slice(&bytes)
                .map_err(|_| "Cannot read the warm-up archive. Original kept.")?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        _ => return Err("Cannot safely read the warm-up archive.".into()),
    };
    cycles.retain(|c| c.started != cycle.started);
    let prediction = forecast(&cycles, cycle);
    cycles.push(cycle.clone());
    cycles.drain(0..cycles.len().saturating_sub(64));
    let out = serde_json::to_vec(&cycles).map_err(|e| e.to_string())?;
    if out.len() > 4_194_304 {
        return Err("Warm-up archive full. Original kept.".into());
    }
    write_replacing(&file, &out).map_err(|e| e.to_string())?;
    Ok(prediction)
}

impl Reference {
    pub fn elapsed(&self) -> f32 {
        self.initial_minutes + self.began.elapsed().as_secs_f32() / 60.
            - self.cycle.points.last().map_or(0., |p| p.minute)
    }
    pub fn can_adjust(&self) -> bool {
        self.cycle.points.len() >= 2
            && self.elapsed() >= 1.
            && self.cycle.points.last().unwrap().minute - self.cycle.points[0].minute >= 1.
    }
}

fn apply_fine(st: &mut ps3300_core::state::SynthEngineState, next: [u8; 3]) -> Result<(), String> {
    let mut preview = st.live_patch.clone();
    for (panel, v) in preview.panels.iter_mut().zip(next) {
        panel[SG_FINE as usize] = v;
    }
    let mut limited = preview.clone();
    st.limiter.enforce(&mut limited);
    if limited != preview {
        return Err("Speaker saver would change other controls. No adjustment made.".into());
    }
    st.edit("Warm-up drift", |p| *p = preview);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> Point {
        Point {
            minute: 0.,
            readings: [[12., -3., 7.]; 3],
            before: [64; 3],
            natural: [0.; 3],
            spread: [0.; 3],
        }
    }
    fn shifted(minute: f32, delta: [f32; 3], before: [u8; 3]) -> Point {
        let b = base();
        let readings = std::array::from_fn(|i| b.readings[i].map(|x| x + delta[i]));
        estimate_drift(&b, minute, readings, before).unwrap()
    }
    #[test]
    fn keeps_custom_tuning_and_does_not_chase_its_own_step() {
        let last = shifted(10., [2., -2., 0.8], [64; 3]);
        let now = shifted(20., [2., -2., 0.8], [64; 3]);
        let out = correction(&base(), &last, &now).unwrap();
        assert_eq!(out, [63, 65, 64]);
        let after = shifted(30., [2. + cents(63), -2. + cents(65), 0.8], out);
        assert!((after.natural[0] - 2.).abs() < 0.001);
        assert_eq!(correction(&base(), &now, &after).unwrap(), out);
    }
    #[test]
    fn rejects_early_noisy_or_extreme_checks_and_skips_reversals() {
        let last = shifted(1., [2.; 3], [64; 3]);
        let check = |point| correction(&base(), &last, &point);
        assert!(check(shifted(1.99, [2.; 3], [64; 3])).is_err());
        assert!(check(shifted(2., [2., 2., 6.1], [64; 3])).is_err());
        assert_eq!(check(shifted(2., [-2.; 3], [64; 3])).unwrap(), [64; 3]);
        let mut r = last.readings;
        r[1][0] += 1.6;
        assert!(check(estimate_drift(&base(), 3., r, [64; 3]).unwrap()).is_err());
        r[1][0] = f32::NAN;
        assert!(estimate_drift(&base(), 3., r, [64; 3]).is_err());
    }
    #[test]
    fn correction_has_a_total_limit() {
        let last = shifted(10., [6.; 3], [64; 3]);
        let now = shifted(20., [6. + cents(61); 3], [61; 3]);
        assert_eq!(correction(&base(), &last, &now).unwrap(), [61; 3]);
    }
    #[test]
    fn one_undo_restores_the_entire_patch() {
        let mut s = ps3300_core::state::SynthEngineState::default();
        let start = s.live_patch.clone();
        apply_fine(&mut s, [63, 65, 64]).unwrap();
        assert_eq!(fine(&s.live_patch), [63, 65, 64]);
        assert_eq!(s.undo().as_deref(), Some("Warm-up drift"));
        assert_eq!(s.live_patch, start);
    }
    fn cycle(day: u64, x: f32) -> Cycle {
        Cycle {
            started: day * 86400000,
            known_start: true,
            device: "A".into(),
            channel: 0,
            patch: HardwarePatch::default(),
            points: vec![base(), shifted(10., [x; 3], [64; 3])],
        }
    }
    #[test]
    fn history_requires_distinct_compatible_starts_and_uses_median() {
        let mut past = vec![
            cycle(1, 2.),
            cycle(2, 3.),
            cycle(2, 4.),
            cycle(3, 5.),
            cycle(4, 6.),
            cycle(5, 7.),
        ];
        past[2].started += 60000;
        past[3].channel = 1;
        past[4].known_start = false;
        let current = cycle(5, 7.);
        assert!(forecast(&past, &current).contains("2/3"));
        past[4].known_start = true;
        assert!(forecast(&past, &current).contains("+4.0"));
    }
    #[test]
    fn archive_replaces_only_its_own_cycle_and_preserves_bad_data() {
        let dir = std::env::temp_dir().join(format!(
            "warmup-{}-{}",
            std::process::id(),
            crate::clock::unix_ms()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("warmup-v1.json");
        for c in [cycle(1, 1.), cycle(2, 2.), cycle(2, 3.)] {
            archive(&dir, &c).unwrap();
        }
        let rows: Vec<Cycle> = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].points[1].natural, [3.; 3]);
        std::fs::write(&path, b"bad").unwrap();
        assert!(archive(&dir, &cycle(3, 4.)).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"bad");
        std::fs::remove_dir_all(dir).unwrap();
    }
    // A prepared check can sit in the runtime queue while the player presses PANIC.
    // Force that ordering without relying on scheduler sleeps or opening any devices.
    #[tokio::test]
    async fn queued_check_cannot_cross_panic_route_or_revocation() {
        use ps3300_midi::EngineConfig;
        let engine = Engine::start(EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        let hub = Arc::new(AudioHub::new());
        let (input, _writer) = HubInput::synthetic("unused", 0, 48000);
        hub.insert(Role::Synth, input.clone());
        let s = Ps3300McpServer::with_hub(
            None,
            engine.clone(),
            PresetLibrary::new(std::env::temp_dir()),
            hub,
        );
        let expected = engine.live_patch();
        for stop in ["PANIC", "connection changed", "cancelled by test"] {
            let route = engine.route_generation() + u64::from(stop == "connection changed");
            let panics = engine.panic_count();
            let op = Operation::new(panics);
            op.bind_route(route);
            let reference = Reference {
                cycle: cycle(1, 3.),
                expected: expected.clone(),
                route,
                panics,
                input: Arc::downgrade(&input),
                began: Instant::now(),
                initial_minutes: 0.,
                report: String::new(),
            };
            let check = Check {
                server: s.clone(),
                reference,
                input: input.clone(),
                strikes: [0; 16],
                op: op.clone(),
                adjust: true,
            };
            match stop {
                "PANIC" => engine.stop_and_panic(),
                "connection changed" => (),
                _ => op.stop_with_reason(stop),
            }
            let why = check
                .run()
                .await
                .err()
                .expect("must refuse before recording");
            assert!(why.contains(stop), "{why}");
            assert!(engine.status().audition.is_none());
            assert_eq!(engine.live_patch(), expected);
        }
    }

    /// A check that hears no pitch names the panel as the window does. Seen failing with the
    /// panel's number in its place: "Panel 1 key 60 failed pitch or level checks."
    #[tokio::test(flavor = "multi_thread")]
    async fn a_check_that_hears_no_pitch_names_the_panel() {
        use ps3300_midi::sysex::{PS3300_FAMILY, PS3300_MEMBER};
        use ps3300_midi::{EngineConfig, FakeSynth, ProgramImage, WireLayout};
        let patch = HardwarePatch::default();
        let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&patch));
        synth.set_identity(PS3300_FAMILY, PS3300_MEMBER, [0, 1, 1, 0]);
        let engine = Engine::start(EngineConfig {
            midi_enabled: false,
            adopt_edit_buffer: true,
            layout: WireLayout::default(),
            fake_synth: Some(synth.clone()),
            ..Default::default()
        });
        let until = Instant::now() + Duration::from_secs(20);
        while !(engine.status().mode_detected && engine.has_edit_buffer()) {
            assert!(Instant::now() < until, "the synth was read: {:?}", engine.status());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let hub = Arc::new(AudioHub::new());
        let (input, mut writer) = HubInput::synthetic("hiss alone", 0, 16_000);
        hub.insert(Role::Synth, input);
        let over = Arc::new(AtomicBool::new(false));
        // While a key is down the input holds a tone at half its sample rate, which is no note's.
        let (done, player) = (over.clone(), synth.clone());
        let feed = std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), 0);
            while !done.load(Ordering::SeqCst) {
                // Whether each note message so far strikes its key.
                let held: Vec<bool> = player
                    .received()
                    .iter()
                    .filter(|m| m.len() == 3 && matches!(m[0] & 0xF0, 0x80 | 0x90))
                    .map(|m| m[0] & 0xF0 == 0x90 && m[2] > 0)
                    .collect();
                while pushed < (start.elapsed().as_secs_f64() * 16_000.0) as usize {
                    let loud = if *held.last().unwrap_or(&false) { 0.1 } else { 1e-4 };
                    writer.push(&[[loud, -loud]; 80].concat());
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let dir = ps3300_core::test_dir::fresh("warm-up-unheard");
        let s = Ps3300McpServer::with_hub(
            None,
            engine.clone(),
            PresetLibrary::new(dir.join("presets")),
            hub,
        );
        let before = engine.live_patch();
        let check = Check::prepare(&s.window_session(), None, None, false).unwrap();
        let why = check.run().await.err().expect("no pitch was heard");
        over.store(true, Ordering::SeqCst);
        feed.join().unwrap();
        assert_eq!(
            why,
            "LEFT key 60 failed pitch or level checks. Nothing adjusted."
        );
        let struck = synth.received().iter().any(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0);
        assert!(struck, "the check played its notes");
        assert_eq!(engine.live_patch(), before);
        engine.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}
