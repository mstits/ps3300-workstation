//! Local feedback and motion design. Only explicit playback goes to the instrument.
use super::*;
use ps3300_core::{
    semantic::PartialSemanticPatch,
    trajectory::{EasingCurve, TrajectoryKeyframe, TrajectorySpec},
};
use std::{fs, path::Path};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Vote {
    shape: [u8; 6],
    hz: f32,
    ms: f32,
    like: bool,
}

impl Vote {
    fn read(e: &AtlasEntry) -> Option<Self> {
        let (src, hz, ms) = layers::Layer::reading(e)?;
        Some(Self {
            shape: layers::shape(&e.knobs.panels[src]),
            hz,
            ms,
            like: true,
        })
    }
    fn distance(self, other: Self) -> f32 {
        let brightness = self.hz.log2() - other.hz.log2();
        let onset = (self.ms + 10.).log2() - (other.ms + 10.).log2();
        brightness.hypot(onset * 0.7)
    }
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Taste(Vec<Vote>);
impl Taste {
    fn learn(&mut self, v: Vote) {
        self.0.retain(|x| x.shape != v.shape);
        self.0.insert(0, v);
        self.0.truncate(64);
    }
    fn score(&self, v: Vote) -> f32 {
        // Average signed similarity with recency weighting. Keep a small
        // novelty bias so feedback can surface an unrated neighbouring patch.
        let mut sum = 0.;
        let mut mass = 0.;
        for (n, x) in self.0.iter().enumerate() {
            let w = 1. / (1. + n as f32 / 8.);
            sum += w * (if x.like { 1. } else { -1. }) / (1. + v.distance(*x).powi(2));
            mass += w;
        }
        sum / mass.max(1.)
            - if self.0.iter().any(|x| x.shape == v.shape) {
                0.16
            } else {
                0.
            }
    }
    fn load(dir: &Path) -> Result<Self, String> {
        let data = match fs::read(dir.join("taste-v1.json")) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        let t: Self = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        if t.0.len() > 64
            || t.0
                .iter()
                .any(|v| !(v.hz > 0. && v.ms >= 0. && v.hz.is_finite() && v.ms.is_finite()))
        {
            return Err("Invalid taste data".into());
        }
        Ok(t)
    }
    fn save(&self, dir: &Path) -> std::io::Result<()> {
        use std::io::Write;
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("taste-{}.tmp", std::process::id()));
        let mut f = fs::File::create_new(&path)?;
        let result = (|| {
            f.write_all(&serde_json::to_vec(self)?)?;
            f.sync_all()?;
            fs::rename(&path, dir.join("taste-v1.json"))
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }
}

fn rank(entries: &[AtlasEntry], taste: &Taste, explore: bool) -> Vec<usize> {
    let mut unique = std::collections::HashSet::new();
    let mut scored: Vec<_> = entries
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(i, e)| {
            let v = Vote::read(e)?;
            if !unique.insert(v.shape) {
                return None;
            }
            let mut score = taste.score(v);
            if explore && let Some(liked) = taste.0.iter().find(|x| x.like) {
                score += v.distance(*liked).min(3.) * 0.45;
            }
            Some((i, score))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.into_iter().map(|x| x.0).collect()
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Gesture {
    Ripple,
    #[default]
    Relay,
    Breath,
    Orbit,
    Arc,
}

impl Gesture {
    const ALL: [Self; 5] = [
        Self::Relay,
        Self::Breath,
        Self::Orbit,
        Self::Arc,
        Self::Ripple,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Ripple => "Ripple",
            Self::Relay => "Relay",
            Self::Breath => "Breath",
            Self::Orbit => "Orbit",
            Self::Arc => "Arc",
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Self::Relay => "Pass the foreground between panels. The other two voices recede.",
            Self::Breath => "Shorten sustain and release in waves. Try repeated key presses.",
            Self::Orbit => "Rotate three overlapping dips in level, timed by measured attacks.",
            Self::Arc => "Draw levels down as envelopes tighten, then unfold in reverse.",
            Self::Ripple => "Stagger three cutoff swells toward the selected filter settings.",
        }
    }
    fn lane(self, patch: &SemanticPatch, i: usize) -> f32 {
        match self {
            Self::Ripple => patch.panels[i].cutoff,
            Self::Breath => patch.panels[i].em_sustain,
            _ => patch.mixer.channel_volume(i),
        }
    }
}

#[derive(Clone, Copy)]
struct Design {
    style: Gesture,
    depth: u8,
    seconds: u64,
    reverse: bool,
    enabled: [bool; 3],
    cycles: u8,
}
impl Default for Design {
    fn default() -> Self {
        Self {
            style: Gesture::Relay,
            depth: 18,
            seconds: 8,
            reverse: false,
            enabled: [true; 3],
            cycles: 1,
        }
    }
}

fn motion(live: &HardwarePatch, picks: &[Vote], design: Design) -> Result<PresetFile, String> {
    let Design {
        style,
        depth,
        seconds,
        reverse,
        enabled,
        cycles,
    } = design;
    if !enabled.iter().any(|v| *v) {
        return Err("Choose at least one panel.".into());
    }

    let mut file = PresetFile::from_hardware("Sound Lab", style.hint(), live);
    file.program_slot = None;
    file.category = "Trajectory".into();
    let mut frames = Vec::new();
    let mut changed = false;
    let total = 8 * usize::from(cycles.clamp(1, 3));
    for frame in 0..=total {
        let step = frame % 8;
        let mut target = PartialSemanticPatch::default();
        for (i, p) in file.patch.panels.iter().enumerate() {
            if !enabled[i] {
                continue;
            }
            let (attack, cutoff) = if picks.is_empty() {
                (175., p.cutoff * 127.)
            } else {
                let pick = picks[i % picks.len()];
                (pick.ms, pick.shape[0] as f32)
            };
            let center = if reverse { 5 - i } else { 3 + i };
            let weight = (1. - (step as f32 - center as f32).abs() / 3.).max(0.);
            let curve = weight.powf(0.65 + (attack / 400.).min(1.5));
            let limit = depth.min(24) as f32;
            if style != Gesture::Ripple {
                let unit = if reverse { 2 - i } else { i };
                let phase = step as f32 / 8.;
                let window = (std::f32::consts::PI * phase).sin().max(0.);
                let body = window.powf(0.65 + (attack / 500.).min(1.));
                let rotation = (std::f32::consts::TAU * (phase - unit as f32 / 3.)).cos();
                let dip = match style {
                    Gesture::Relay => body * (1. - curve),
                    Gesture::Orbit => body * (0.55 + 0.45 * rotation),
                    Gesture::Arc => body * (0.45 + 0.55 * curve),
                    Gesture::Breath => curve,
                    Gesture::Ripple => unreachable!(),
                };
                let amount = limit * dip / 127.;
                if style != Gesture::Breath {
                    let base = file.patch.mixer.channel_volume(i);
                    let v = (base - amount).max(0.);
                    target.mixer_mut().set_volume(i, v);
                    changed |= (base - v) * 127. > 0.5;
                }
                if matches!(style, Gesture::Breath | Gesture::Arc) {
                    let sus = (p.em_sustain - amount).max(0.);
                    let rel = (p.em_release - limit * curve / 127.).max(0.);
                    target.panel_mut(i).em_sustain = Some(sus);
                    target.panel_mut(i).em_release = Some(rel);
                    changed |= (p.em_sustain - sus).max(p.em_release - rel) * 127. > 0.5;
                }
                continue;
            }
            let diff = (cutoff - p.cutoff * 127.).clamp(-limit, limit);
            let delta = if diff.abs() < 1. {
                if p.cutoff > 0.5 { -limit } else { limit }
            } else {
                diff
            };
            let value = (p.cutoff + delta * curve / 127.).clamp(0., 1.);
            changed |= (value - p.cutoff).abs() > 0.5 / 127.;
            target.panel_mut(i).cutoff = Some(value);
        }
        frames.push(TrajectoryKeyframe {
            time_norm: frame as f32 / total as f32,
            easing: EasingCurve::EaseInOutCubic,
            patch_target: target,
            note_events: vec![],
            physical: None,
        });
    }
    if !changed {
        return Err("Nothing would move. Turn Depth up.".into());
    }
    let spec = TrajectorySpec {
        name: style.name().into(),
        duration_ms: seconds * 1000,
        keyframes: frames,
        audition_notes: vec![],
        release_notes_at_end: false,
    };
    spec.resolve(&file.patch).map_err(|e| e.to_string())?;
    file.trajectory = Some(spec);
    Ok(file)
}

// A bounded display trace, sampled only while this view is open. Never retain
// audio samples or keep the input alive after the device changes.
struct Run {
    dials: Option<teach::DialPlan>,
    name: String,
    born: std::time::Instant,
    duration: Duration,
    route: u64,
    panic: u64,
    start_ms: u64,
    baseline: HardwarePatch,
    skips: u64,
    frames: u64,
    input: std::sync::Weak<ps3300_audio::HubInput>,
    samples: Vec<(f32, f32)>,
    last: Option<std::time::Instant>,
    interrupted: bool,
}

fn inspect_motion(
    ui: &mut Ui,
    base: &SemanticPatch,
    resolved: &ps3300_core::trajectory::ResolvedTrajectory,
    design: Design,
    cursor: &mut f32,
) {
    let style = design.style;
    let lane = match style {
        Gesture::Ripple => "cutoff",
        Gesture::Breath => "sustain",
        _ => "level",
    };
    ui.small(format!(
        "Silent preview · drag to inspect {lane} changes from the starting sound"
    ));
    let (r, hit) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 56.),
        egui::Sense::click_and_drag(),
    );
    ui.painter()
        .rect_filled(r, 3., egui::Color32::from_gray(19));
    ui.painter()
        .hline(r.x_range(), r.center().y, (1., egui::Color32::DARK_GRAY));
    let samples: [_; 65] = std::array::from_fn(|n| {
        let patch = resolved.sample(n as f32 / 64.);
        std::array::from_fn::<_, 3, _>(|i| style.lane(&patch, i))
    });
    for (i, color) in PANEL_COLORS.into_iter().enumerate() {
        if !design.enabled[i] {
            continue;
        }
        let pts = (0..=64)
            .map(|n| {
                let t = n as f32 / 64.;
                let delta = samples[n][i] - style.lane(base, i);
                egui::pos2(
                    r.left() + r.width() * t,
                    r.center().y - delta * 127. * 24. / design.depth as f32,
                )
            })
            .collect();
        ui.painter()
            .add(egui::Shape::line(pts, egui::Stroke::new(1.6, color)));
    }
    if let Some(pos) = hit.interact_pointer_pos() {
        *cursor = ((pos.x - r.left()) / r.width().max(1.)).clamp(0., 1.);
    }
    let count = 8. * f32::from(design.cycles.clamp(1, 3));
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(*cursor > 0., egui::Button::new("Previous point"))
            .clicked()
        {
            *cursor = ((*cursor * count).ceil() - 1.).max(0.) / count;
        }
        if ui
            .add_enabled(*cursor < 1., egui::Button::new("Next point"))
            .clicked()
        {
            *cursor = ((*cursor * count).floor() + 1.).min(count) / count;
        }
        ui.monospace(format!(
            "{:.2} / {} s",
            *cursor * design.seconds as f32,
            design.seconds
        ));
    });
    ui.painter().vline(
        r.left() + r.width() * *cursor,
        r.y_range(),
        (1., egui::Color32::WHITE),
    );
    let at = resolved.sample(*cursor);
    ui.columns(3, |cols| {
        for (i, color) in PANEL_COLORS.into_iter().enumerate() {
            let col = &mut cols[i];
            col.colored_label(color, format!("{} · CC", UNITS[i]));
            if !design.enabled[i] {
                col.small("Unchanged");
                continue;
            }
            let mut show = |name: &str, start: f32, value: f32| {
                col.small(format!("{name} {:.0} to {:.0}", start * 127., value * 127.));
            };
            show(lane, style.lane(base, i), style.lane(&at, i));
            if style == Gesture::Arc {
                show(
                    "sustain",
                    base.panels[i].em_sustain,
                    at.panels[i].em_sustain,
                );
            }
            if matches!(style, Gesture::Arc | Gesture::Breath) {
                show(
                    "release",
                    base.panels[i].em_release,
                    at.panels[i].em_release,
                );
            }
            if !base.mixer.channel_on(i) || base.mixer.channel_volume(i) == 0. {
                col.small("Mixer off or at zero");
            }
        }
    });
}

fn draw_level(ui: &mut Ui, samples: &[(f32, f32)], height: f32) {
    let (r, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(r);
    painter.rect_filled(r, 3., egui::Color32::from_gray(18));
    let y = |db: f32| r.bottom() - (db.clamp(-72., 0.) + 72.) * height / 72.;
    for db in [-48., -24., -8.] {
        painter.hline(
            r.x_range(),
            y(db),
            egui::Stroke::new(
                0.7,
                if db == -8. {
                    KORG_ORANGE.gamma_multiply(0.55)
                } else {
                    egui::Color32::from_gray(60)
                },
            ),
        );
    }
    for &(t, db) in samples {
        let x = r.left() + t * r.width();
        painter.vline(
            x,
            y(db)..=r.bottom(),
            egui::Stroke::new(2., if db >= -8. { LED_RED } else { VFD_CYAN }),
        );
    }
}

struct PerformanceReport {
    trips: Option<(bool, String)>,
    start_ms: u64,
    name: String,
    summary: String,
    detail: String,
    samples: Vec<(f32, f32)>,
}

// The counters span the worker's lifetime. The optional trace describes
// just the most recent late wake and may be absent under contention.
fn last_wake(count: u64, elapsed: Duration, event: Option<ps3300_midi::engine::GridSkip>) -> Option<String> {
    let e = event?;
    if !e.in_playback || e.places == 0 || u64::from(e.places) > count || Duration::from_millis(e.age_ms) > elapsed {
        return None;
    }
    let wait = e.wait.map_or_else(
        || "No wait trace for this wake.".to_owned(),
        |w| format!(
            "{} of {} ticks had passed before the wait. {:.2} ms requested, {:.2} ms elapsed, {:.2} ms after return.",
            e.before_wait, e.places, w.requested_ms, w.elapsed_ms, w.after_return_ms
        ),
    );
    Some(format!("Last skip · worker woke {:.2} ms late. {wait}", e.late_ms))
}

impl Run {
    fn same(
        &self,
        engine: &Engine,
        input: Option<&std::sync::Arc<ps3300_audio::HubInput>>,
    ) -> bool {
        engine.route_generation() == self.route
            && engine.panic_count() == self.panic
            && input
                .is_some_and(|i| i.is_live() && self.input.ptr_eq(&std::sync::Arc::downgrade(i)))
    }
    fn sample(&mut self, t: f32, input: &ps3300_audio::HubInput) {
        if self.samples.len() >= 320
            || self
                .last
                .is_some_and(|s| s.elapsed() < Duration::from_millis(95))
        {
            return;
        }
        self.last = Some(std::time::Instant::now());
        if let Ok(Some(db)) = input.checked_level(0.1)
            && db.is_finite()
        {
            self.samples.push((t.clamp(0., 1.), db));
        }
    }
    fn finish(self, engine: &Engine, live: &HardwarePatch, frames: u64) -> PerformanceReport {
        use ps3300_midi::send_log::{Outcome, PlaybackKind, Since};
        let timing = engine.tick_lateness();
        let n = timing.skipped_in_playback.saturating_sub(self.skips);
        let gaps = frames.saturating_sub(self.frames);
        let level = self
            .samples
            .iter()
            .map(|(_, v)| *v)
            .reduce(f32::max)
            .map_or_else(|| "No level".to_owned(), |v| format!("Peak {v:.1} dBFS"));
        let matched = self.baseline.diff(live).next().is_none();
        let elapsed = self.born.elapsed();
        let valid = !self.interrupted
            && elapsed + Duration::from_millis(80) >= self.duration
            && elapsed < self.duration + Duration::from_secs(1);
        let summary = if !valid {
            "Interrupted or observation lost. Check controls.".to_owned()
        } else {
            format!(
                "{level} · {n} MIDI ticks skipped · {gaps} input frames lost · {}",
                if matched {
                    "App controls match"
                } else {
                    "App controls changed"
                }
            )
        };
        let mut trips = None;
        let mut detail = if valid {
            engine.send_log().window(Since::LastPlayback).and_then(|w| {
                let p = w.playback.as_ref()?;
                if p.kind != PlaybackKind::Trajectory
                    || p.name != self.name
                    || p.length != self.duration
                    || w.messages_lost.entries != 0
                    || engine.send_log().instant(p.started) + Duration::from_millis(50) < self.born
                {
                    return None;
                }
                if let Some(plan) = &self.dials {
                    trips = Some(plan.trips(w.messages.iter().map(|m| (m.outcome, m.bytes()))));
                }
                let ok = w
                    .messages
                    .iter()
                    .filter(|m| m.outcome == Outcome::Accepted)
                    .count();
                let longest = w
                    .messages
                    .iter()
                    .map(|m| m.took)
                    .max()
                    .unwrap_or_default()
                    .as_secs_f64()
                    * 1000.;
                Some(format!(
                    "Port accepted {ok}/{} messages · slowest send {longest:.2} ms",
                    w.messages.len()
                ))
            })
        } else {
            None
        }
        .unwrap_or_else(|| "No complete port log for this run.".into());
        if valid && let Some(wake) = last_wake(n, elapsed, timing.last_playback_skip) {
            detail.push('\n');
            detail.push_str(&wake);
        }
        PerformanceReport {
            trips,
            start_ms: self.start_ms,
            name: self.name,
            summary,
            detail,
            samples: self.samples,
        }
    }
}

impl Discovery {
    pub(super) fn observe_dials(&mut self, plan: teach::DialPlan) -> Option<u64> {
        let run = self.run.as_mut()?;
        run.dials = Some(plan);
        Some(run.start_ms)
    }

    pub(super) fn show_result(&self, ui: &mut Ui, start: u64) {
        let Some(report) = self.history.iter().find(|r| r.start_ms == start) else {
            ui.label("Observation lost. Check the dial before playing again.");
            return;
        };
        ui.label(&report.summary);
        if let Some((ok, text)) = &report.trips {
            ui.colored_label(if *ok { VFD_CYAN } else { WARN_ORANGE }, text);
            if !ok {
                ui.colored_label(WARN_ORANGE, "Check the dials. The port log differs from the plan.");
            }
        }
        let details = ui.collapsing("Timing details", |ui| {
            ui.label(&report.detail);
            ui.label("No edit-buffer readback. A late MIDI tick alone cannot tell you how a note sounded.")
        });
        // Reveal the last line in a short window once the expander settles.
        // Do not keep pulling the view down when the player scrolls back up.
        let key = details.header_response.id.with("revealed");
        let revealed = ui.data_mut(|d| {
            let was = d.get_temp::<bool>(key).unwrap_or(false);
            d.insert_temp(key, details.fully_open());
            was
        });
        if !revealed && details.fully_open() && let Some(end) = details.body_returned {
            end.scroll_to_me(None);
        }
    }

    pub(super) fn observe(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        live: &HardwarePatch,
        input: Option<&std::sync::Arc<ps3300_audio::HubInput>>,
    ) {
        let Some(run) = self.run.as_mut() else { return };
        run.interrupted |= !run.same(engine, input);
        let status = engine.status();
        if let Some(t) = status.trajectory {
            if t.started_ms != run.start_ms || t.name != run.name {
                self.run = None;
                return;
            }
            if !run.interrupted
                && let Some(i) = input
            {
                run.sample(t.progress, i);
            }
            ui.horizontal(|ui| {
                ui.colored_label(KORG_ORANGE, RichText::new("SYNTH INPUT").strong());
                ui.monospace(format!(
                    "{:.1} / {:.1} s",
                    t.elapsed_ms as f32 / 1000.,
                    t.duration_ms as f32 / 1000.
                ));
            });
            draw_level(ui, &run.samples, 88.);
            // Teach shows the values of the dials actually moving. Keep
            // those controls and the stop warning above the fold.
            if run.dials.is_some() {
                return;
            }
            let sem = SemanticPatch::from_hardware(live);
            ui.monospace("UNIT        LEVEL    SUSTAIN    RELEASE     CUTOFF");
            for (i, color) in PANEL_COLORS.into_iter().enumerate() {
                let p = &sem.panels[i];
                let cc = ps3300_core::codec::unit_to_cc;
                ui.colored_label(
                    color,
                    RichText::new(format!(
                        "{:<7} {:>8} {:>10} {:>10} {:>10}",
                        UNITS[i],
                        cc(sem.mixer.channel_volume(i)),
                        cc(p.em_sustain),
                        cc(p.em_release),
                        cc(p.cutoff)
                    ))
                    .monospace(),
                );
            }
        } else if let Some(run) = self.run.take() {
            let report = run.finish(engine, live, input.map_or(0, |i| i.stats().dropped_frames));
            self.message = format!("{} · {}", report.name, report.summary);
            self.history.insert(0, report);
            self.history.truncate(4);
        }
    }
}
#[derive(Default)]
pub(super) struct Discovery {
    run: Option<Run>,
    history: Vec<PerformanceReport>,
    audition_panel: usize,
    taste: Option<Result<Taste, String>>,
    order: Option<Vec<usize>>,
    // A vote changes the next ranking, never the set under the player's hands.
    votes_changed: bool,
    confirm_reset: bool,
    pub(super) focus_motion: bool,
    explore: bool,
    design: Design,
    motion_cursor: f32,
    copy_name: String,
    pub(super) play: Option<PresetFile>,
    offset: usize,
    pub(super) message: String,
}
impl Discovery {
    pub(super) fn quiet_preview(&self) -> bool {
        self.history.first().is_some_and(|r| {
            r.name.starts_with("Listen ·")
                && !r.samples.is_empty()
                && r.samples.iter().all(|(_, db)| *db < -48.)
        })
    }
    pub(super) fn reload_ratings(&mut self) {
        self.taste = None;
        self.invalidate();
    }
    pub(super) fn invalidate(&mut self) {
        self.order = None;
        self.offset = 0;
        self.votes_changed = false;
        self.confirm_reset = false;
    }
}
impl Lab {
    pub(super) fn discover(&mut self, ui: &mut Ui, live: &HardwarePatch) -> Option<PresetFile> {
        self.poll();
        ui.horizontal(|ui| {
            let previous = self.discovery.focus_motion;
            ui.selectable_value(&mut self.discovery.focus_motion, false, "Discover");
            ui.selectable_value(&mut self.discovery.focus_motion, true, "Play");
            if ui.button("Teach a dial").clicked() {
                self.page = Page::Teach;
            }
            if self.discovery.focus_motion != previous {
                self.discovery.confirm_reset = false;
                self.discovery.message.clear();
            }
            ui.separator();
            if ui.button("Refresh takes").clicked() {
                self.discovery.reload_ratings();
                self.load();
            }
        });
        if self.page == Page::Teach {
            return None;
        }
        if self.pending.is_some() {
            ui.spinner();
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            return None;
        }
        if let Some(err) = &self.error {
            home_short::label(ui, None, err);
            if self.discovery.focus_motion {
                return motion_editor(ui, live, &mut self.discovery, &[], self.saving.is_some());
            }
            return None;
        }
        let entries = &self.atlas.as_ref()?.entries;
        let d = &mut self.discovery;
        let dir = self.store.dir();
        let taste = match d.taste.get_or_insert_with(|| {
            dir.map(Taste::load)
                .unwrap_or_else(|| Err("No local atlas directory".into()))
        }) {
            Ok(t) => t,
            Err(e) => {
                home_short::label(ui, None, &format!("Could not read local preferences. {e}"));
                if d.focus_motion {
                    return motion_editor(ui, live, d, &[], self.saving.is_some());
                }
                return None;
            }
        };
        let mut update = None;
        if !d.focus_motion {
            ui.horizontal(|ui| {
                let count = taste.0.len();
                ui.label(if count == 1 { "1 local rating".to_owned() } else { format!("{count} local ratings") });
                if d.confirm_reset {
                    if ui.button("Keep ratings").clicked() {
                        d.confirm_reset = false;
                    }
                    return;
                }
                if ui.toggle_value(&mut d.explore, "Explore farther").changed() {
                    d.order = None;
                    d.offset = 0;
                    d.votes_changed = false;
                }
                if !taste.0.is_empty() && ui.button("Reset ratings").clicked() {
                    d.confirm_reset = true;
                }
            });
            ui.small(if d.confirm_reset {
                "Clear all your votes on this Mac? Measured takes stay."
            } else if d.votes_changed {
                "Ratings saved. These sounds stay on their panels."
            } else if taste.0.is_empty() {
                "Newest takes first. Rate brightness and attack to personalize."
            } else {
                "Ranked by brightness and attack. Ratings stay on this Mac."
            });
            // A second click on Reset must not reach the destructive action.
            if d.confirm_reset && ui.push_id("confirm_taste_reset", |ui| ui.button("Clear all ratings")).inner.clicked() {
                update = Some(Taste::default());
            }
        }
        let order = d
            .order
            .get_or_insert_with(|| rank(entries, taste, d.explore));
        if order.is_empty() && !d.focus_motion {
            ui.label("No measured takes yet. Try your current sound or measure a panel to start training your preferences.");
            if ui.button("Play my current sound").clicked() {
                d.message.clear();
                d.focus_motion = true;
            }
            if ui.button("Review a measurement").clicked() {
                self.open_measure();
            }
            return None;
        }
        let mut chosen = vec![];
        let mut preview = SemanticPatch::default();
        let mut modes = [Envelope::Keep; 3];
        for (i, &idx) in order
            .iter()
            .cycle()
            .skip(d.offset)
            .take(order.len().min(3))
            .enumerate()
        {
            let e = &entries[idx];
            let (src, hz, ms) = layers::Layer::reading(e)?;
            let v = Vote::read(e)?;
            chosen.push(v);
            if d.focus_motion {
                continue;
            }
            preview.panels[i] = e.knobs.panels[src];
            modes[i] = Envelope::Full;
            ui.separator();
            ui.horizontal(|ui| {
                ui.add_sized([57., 20.], egui::Label::new(RichText::new(UNITS[i]).color(PANEL_COLORS[i])));
                if ui
                    .button("Hear")
                    .on_hover_text("One quiet note with this filter and envelope, then restore")
                    .clicked()
                {
                    let mut draft = live.clone();
                    for (cc, v) in [
                        pn::DLPF_CUTOFF,
                        pn::DLPF_EXPAND,
                        pn::EM_ATTACK,
                        pn::EM_DECAY,
                        pn::EM_SUSTAIN,
                        pn::EM_RELEASE,
                    ]
                    .into_iter()
                    .zip(v.shape)
                    {
                        draft.panels[i][cc as usize] = v;
                    }
                    match hear(live, &draft, std::array::from_fn(|j| i == j), UNITS[i]) {
                        Ok(file) => d.play = Some(file),
                        Err(err) => d.message = err,
                    }
                }
                ui.add_sized([119., 20.], egui::Label::new(format!("{hz:.0} Hz   {ms:.0} ms")))
                    .on_hover_text(format!("Original take · {} · {}", e.patch_name, e.id));
                for (like, label) in [(true, "More"), (false, "Less")] {
                    let selected = taste.0.iter().any(|x| x.shape == v.shape && x.like == like);
                    if ui
                        .selectable_label(selected, label)
                        .on_hover_text(if selected { "Remove this rating" } else { "Rank similar measured sounds higher or lower" })
                        .clicked()
                    {
                        let mut t = taste.clone();
                        if selected {
                            t.0.retain(|x| x.shape != v.shape)
                        } else {
                            t.learn(Vote { like, ..v })
                        }
                        update = Some(t);
                    }
                }
            });
        }
        if !d.focus_motion {
            let mut review = false;
            let count = order.len();
            ui.horizontal(|ui| {
                review = ui
                    .button("Review on panels")
                    .on_hover_text("Replace the preview with these filters and envelopes")
                    .clicked();
                let next = if d.votes_changed {
                    if taste.0.is_empty() { "Show newest" } else { "Show new picks" }
                } else {
                    "Next set"
                };
                if count > 1 && ui.button(next).clicked() {
                    d.confirm_reset = false;
                    if d.votes_changed {
                        d.order = None;
                        d.offset = 0;
                        d.votes_changed = false;
                    } else {
                        d.offset = (d.offset + if count > 3 { 3 } else { 1 }) % count;
                    }
                }
            });
            if let Some(next) = update
                && let Some(dir) = dir
            {
                d.confirm_reset = false;
                match next.save(dir) {
                    Ok(()) => {
                        *taste = next;
                        d.votes_changed = true;
                        d.message.clear();
                    }
                    Err(e) => {
                        tracing::warn!("Could not save local ratings. {e}");
                        d.message = format!("Ratings unchanged. {e}");
                    }
                }
            }
            ui.separator();
            ui.label("Hear plays one quiet note. Choose More or Less for similar sounds. Select the same rating again to remove it.");
            ui.small("Hz and ms show brightness and attack from the original take.");
            if !d.message.is_empty() {
                home_short::label(ui, None, &d.message);
            }
            if ui.button("Use this set to shape a movement").clicked() {
                d.message.clear();
                d.focus_motion = true;
            }
            if review {
                self.clear();
                self.active = modes.map(|m| m != Envelope::Keep);
                self.idea_source = Some(modes);
                self.source = Some(("Discover · measured filters and envelopes".into(), preview));
                self.page = Page::Panels;
            }
            return None;
        }
        motion_editor(ui, live, d, &chosen, self.saving.is_some())
    }
}

const NO_MOVEMENT: &str = "This sound has no movement to play. Choose another one.";

fn motion_editor(
    ui: &mut Ui,
    live: &HardwarePatch,
    d: &mut Discovery,
    chosen: &[Vote],
    saving: bool,
) -> Option<PresetFile> {
    ui.label("Choose how the panels move");
    if chosen.is_empty() {
        ui.label("Using your current controls with fixed timing. No measured takes required.");
    } else {
        ui.label("The curves show your current sound shaped by measured takes. Change the set in Discover.");
    }
    let design = &mut d.design;
    ui.horizontal(|ui| {
        ui.colored_label(KORG_ORANGE, RichText::new("MOVEMENT").strong());
        for g in Gesture::ALL {
            ui.selectable_value(&mut design.style, g, g.name())
                .on_hover_text(g.hint());
        }
    });
    let style = design.style;
    ui.label(style.hint());
    ui.horizontal(|ui| {
        for (i, color) in PANEL_COLORS.into_iter().enumerate() {
            ui.toggle_value(&mut design.enabled[i], RichText::new(UNITS[i]).color(color));
        }
        ui.checkbox(&mut design.reverse, "Reverse");
        egui::ComboBox::from_id_salt("cycles")
            .width(66.)
            .selected_text(format!("{}x", design.cycles))
            .show_ui(ui, |ui| {
                for i in 1..=3 {
                    ui.selectable_value(&mut design.cycles, i, format!("{i}x"));
                }
            });
    });
    ui.add(egui::Slider::new(&mut design.depth, 1..=24).text("Depth · CC steps"));
    ui.add(egui::Slider::new(&mut design.seconds, 3..=30).text("Total seconds"));
    let mut save = None;
    match motion(live, chosen, *design) {
        Ok(mut file) => {
            let resolved = file.trajectory.as_ref()?.resolve(&file.patch).ok()?;
            inspect_motion(ui, &file.patch, &resolved, *design, &mut d.motion_cursor);
            ui.label("Play movement moves controls while you play. Test buttons play a note.");
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new("Play movement").color(VFD_CYAN))
                    .on_hover_text(
                        "Controls only. Play your own keys. PANIC may leave the last values.",
                    )
                    .clicked()
                {
                    d.play = Some(file.clone());
                }
                if !design.enabled[d.audition_panel] {
                    d.audition_panel = design.enabled.iter().position(|v| *v).unwrap_or(0);
                }
                egui::ComboBox::from_id_salt("test unit")
                    .width(70.)
                    .selected_text(UNITS[d.audition_panel])
                    .show_ui(ui, |ui| {
                        for (i, name) in UNITS.iter().enumerate() {
                            if design.enabled[i] {
                                ui.selectable_value(&mut d.audition_panel, i, *name);
                            }
                        }
                    });
                if ui
                    .add_enabled(design.seconds <= 8, egui::Button::new("Test key 60"))
                    .on_hover_text("Hear the movement with one held key on the selected panel.")
                    .on_disabled_hover_text("Set total duration to eight seconds or less.")
                    .clicked()
                {
                    match with_test_key(&file, d.audition_panel) {
                        Ok(preview) => d.play = Some(preview),
                        Err(e) => d.message = e,
                    }
                }
            });
            ui.horizontal(|ui|{
                if ui.add_enabled(design.enabled==[true;3] && design.seconds<=12,egui::Button::new(RichText::new("Test all three").color(KORG_ORANGE)))
                    .on_hover_text("One held test key across all three panels at reduced levels. No stored program changes.")
                    .on_disabled_hover_text("Select all panels and set total time to 12 seconds or less.")
                    .clicked(){
                    match ensemble(&file){Ok(p)=>d.play=Some(p),Err(e)=>d.message=e}
                }
            });
            ui.horizontal_wrapped(|ui| {
                let direction = if design.reverse { "R-L" } else { "L-R" };
                let default = format!("{} {direction} {}s", style.name(), design.seconds);
                ui.add(egui::TextEdit::singleline(&mut d.copy_name)
                    .hint_text(&default).char_limit(80).desired_width(165.));
                let label = if saving { "Saving…" } else { "Save movement" };
                if ui.add_enabled(!saving, egui::Button::new(label)).clicked() {
                    let name = d.copy_name.trim();
                    file.name = if name.is_empty() { default } else { name.to_owned() };
                    save = Some(file);
                }
            });
            ui.label("Saves the full patch and the movement on this Mac. Duplicate names get a number.");
            ui.label("Preset recall starts the movement and may round 10-bit settings. Tests stay out of saved presets.");
        }
        Err(e) => {
            ui.label(e);
        }
    }
    ui.label(&d.message);
    if !d.history.is_empty() {
        ui.collapsing("Compare recent runs",|ui|{
            ui.small("Sampled 100 ms input peaks. Port counts show delivery to CoreMIDI. No audio is saved.");
            for r in &d.history{
                ui.separator();
                ui.colored_label(VFD_CYAN,&r.name);
                ui.label(&r.summary);
                ui.small(&r.detail);
                draw_level(ui,&r.samples,44.);
            }
        });
    }
    save
}

// Audition one reference key across all units. Keep the user's saved
// trajectory note-free. Attenuate before note-on and let the tail decay
// before restoring the original mixer. Never raise a quiet channel.
fn ensemble(file: &PresetFile) -> Result<PresetFile, String> {
    use ps3300_core::trajectory::{NoteAction, TrajectoryNoteEvent};
    let mut preview = file.clone();
    let t = preview.trajectory.as_mut().ok_or(NO_MOVEMENT)?;
    if !(3000..=12000).contains(&t.duration_ms)
        || !t.audition_notes.is_empty()
        || t.keyframes.iter().any(|k| !k.note_events.is_empty())
    {
        return Err("Choose a movement of 3 to 12 seconds.".into());
    }
    for (i, name) in UNITS.iter().enumerate() {
        if !file.patch.mixer.channel_on(i) || file.patch.mixer.channel_volume(i) < 2. / 127. {
            return Err(format!(
                "{name} is muted or too quiet. Check its mixer level."
            ));
        }
    }
    let resolved = t.resolve(&file.patch).map_err(|e| e.to_string())?;
    let mut home = t.keyframes.first().ok_or(NO_MOVEMENT)?.clone();
    for (i, level) in (0..3).map(|i| (i, file.patch.mixer.channel_volume(i))) {
        home.patch_target.mixer_mut().set_volume(i, level);
    }
    for k in &mut t.keyframes {
        let mix = resolved.sample(k.time_norm).mixer;
        for i in 0..3 {
            let v = mix
                .channel_volume(i)
                .min(file.patch.mixer.channel_volume(i));
            k.patch_target
                .mixer_mut()
                .set_volume(i, (v * 0.62).min(42. / 127.));
        }
        k.time_norm = 0.1 + 0.68 * k.time_norm;
    }
    home.time_norm = 0.;
    t.keyframes.insert(0, home.clone());
    let mut tail = t.keyframes.last().unwrap().clone();
    tail.time_norm = 0.94;
    t.keyframes.push(tail);
    home.time_norm = 1.;
    t.keyframes.push(home);
    t.name = format!("{} · all three", t.name);
    for (time_norm, action) in [(0.14, NoteAction::Hold), (0.76, NoteAction::Release)] {
        for panel in 1..=3 {
            t.audition_notes.push(TrajectoryNoteEvent {
                time_norm,
                notes: vec![60],
                velocity: 48,
                action,
                panel: Some(panel),
            });
        }
    }
    t.release_notes_at_end = true;
    t.resolve(&file.patch).map_err(|e| e.to_string())?;
    Ok(preview)
}

fn with_test_key(file: &PresetFile, i: usize) -> Result<PresetFile, String> {
    use ps3300_core::trajectory::{NoteAction, TrajectoryNoteEvent};
    let mut preview = file.clone();
    let t = preview.trajectory.as_mut().ok_or(NO_MOVEMENT)?;
    if i >= 3
        || t.duration_ms > 8000
        || !t.audition_notes.is_empty()
        || t.keyframes.iter().any(|k| !k.note_events.is_empty())
    {
        return Err("Choose a movement of eight seconds or less.".into());
    }
    if !file.patch.mixer.channel_on(i) || file.patch.mixer.channel_volume(i) <= 0. {
        return Err("That channel is muted.".into());
    }
    t.name = format!("{} · {} test", t.name, UNITS[i]);
    t.audition_notes = [(0.1, NoteAction::Hold), (0.9, NoteAction::Release)]
        .into_iter()
        .map(|(time_norm, action)| TrajectoryNoteEvent {
            time_norm,
            notes: vec![60],
            velocity: 64,
            action,
            panel: Some(i as u8 + 1),
        })
        .collect();
    t.release_notes_at_end = true;
    Ok(preview)
}

// Reject a gesture that would quantize any touched off-grid control.
// Re-read on every start, including after switching MIDI ports.
pub(super) fn exact_motion(
    image: &ps3300_midi::sysex::ProgramImage,
    live: &HardwarePatch,
    spec: &TrajectorySpec,
) -> Result<(), String> {
    use ps3300_core::{
        cc::{mixer, panel},
        codec::cc_to_ten_bit,
        hardware::CcTarget,
    };

    let resolved = spec
        .resolve(&SemanticPatch::from_hardware(live))
        .map_err(|e| e.to_string())?;
    for frame in &spec.keyframes {
        let patch = resolved
            .sample(frame.time_norm)
            .to_hardware(Default::default());
        for (i, unit) in UNITS.iter().enumerate() {
            let target = CcTarget::Panel(i as u8);
            for (t, cc, name) in [
                (CcTarget::Mixer, mixer::CH_VOLUME[i], "level"),
                (target, panel::EM_RELEASE, "release"),
                (target, panel::EM_SUSTAIN, "sustain"),
                (target, panel::DLPF_CUTOFF, "cutoff"),
            ] {
                let raw = live.get(t, cc);
                if raw != patch.get(t, cc) && image.ten_bit(t, cc) != Some(cc_to_ten_bit(raw)) {
                    return Err(format!(
                        "{unit} {name} has a fine setting. Deselect {unit} or choose a different movement."
                    ));
                }
            }
        }
        // Also cover controls moved by the reference fit, including all nine resonators.
        for (target, cc, _) in patch.diff(live) {
            let raw = live.get(target, cc);
            if image
                .ten_bit(target, cc)
                .is_some_and(|v| v != cc_to_ten_bit(raw))
            {
                let unit = match target {
                    CcTarget::Panel(i) => UNITS[i as usize],
                    _ => "Mixer",
                };
                return Err(format!(
                    "{unit} control {cc} has a fine setting. Choose another movement."
                ));
            }
        }
    }
    Ok(())
}

impl Ps3300App {
    /// What the synth holds now, or what to do when that has not been read.
    pub(super) fn sound_on_synth(&self) -> Result<ps3300_midi::sysex::ProgramImage, &'static str> {
        self.engine.image_on_synth().ok_or(NOT_READ)
    }

    pub(super) fn perform_motion(
        &mut self,
        live: &HardwarePatch,
        file: PresetFile,
    ) -> Result<String, String> {
        self.perform_motion_if(live, file, |_| Ok(()))
    }

    pub(super) fn perform_motion_if(
        &mut self,
        live: &HardwarePatch,
        file: PresetFile,
        check: impl Fn(&Engine) -> Result<(), String>,
    ) -> Result<String, String> {
        let spec = file.trajectory.ok_or(NO_MOVEMENT)?;
        if !spec.audition_notes.is_empty()
            && self.hub.call_output().is_some()
            && !self.hub.call_private()
        {
            return Err("Mute PS-3300 Call before testing a note.".into());
        }
        let route = self.engine.route_generation();
        let panic = self.engine.panic_count();
        check(&self.engine)?;
        let s = self.engine.status();
        if !s.on_hardware()
            || !s.mode_detected
            || !s.layout.multi_channel
            || !s.capabilities.as_ref().is_some_and(|v| v.is_ps3300)
        {
            return Err("Connect the PS-3300 in multi-channel mode.".into());
        }
        let server = self
            .guard_server
            .as_ref()
            .ok_or(NOT_RUNNING)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        if self.comparing()
            || self.slot_write.is_some()
            || self.recorder.busy()
            || self.recorder.going().is_some()
            || s.trajectory.is_some()
            || s.midi_playback.is_some()
            || s.audition.is_some_and(|a| a.until_ms > now)
            || !s.held_notes.is_empty()
            || !s.keyboard_notes_seen.held.is_empty()
            || self.engine.control_status().lease.is_some()
            || self.engine.policy_status().is_some()
            || self.engine.program_change_pending().is_some()
            || server.active_job_summary().is_some()
        {
            return Err("Release keys and finish other activity before playing.".into());
        }
        if !self.engine.read(|s| s.limiter.speaker_saver) {
            return Err("Turn on Speaker saver first.".into());
        }
        let image = self.sound_on_synth()?;
        exact_motion(&image, live, &spec)?;
        let input = self
            .hub
            .input(ps3300_audio::Role::Synth)
            .filter(|v| v.is_live())
            .ok_or("Select a live synth input in Settings.")?;
        if input
            .level_reading(0.2)
            .is_none_or(|v| !v.is_finite() || v > -40.)
        {
            return Err("Wait for the synth input to fall quiet.".into());
        }
        self.take_control("Sound Lab movement");
        let name = spec.name.clone();
        let mut run = Run {
            dials: None,
            name: name.clone(),
            born: std::time::Instant::now(),
            duration: Duration::from_millis(spec.duration_ms),
            route,
            panic,
            start_ms: 0,
            baseline: live.clone(),
            skips: self.engine.tick_lateness().skipped_in_playback,
            frames: input.stats().dropped_frames,
            input: std::sync::Arc::downgrade(&input),
            samples: Vec::new(),
            last: None,
            interrupted: false,
        };
        self.guard_server
            .as_ref()
            .ok_or(NOT_RUNNING)?
            .guard_lab_motion(&name, || {
                check(&self.engine)?;
                if self.engine.panic_count() != panic
                    || self.engine.route_generation() != route
                    || self.engine.image_on_synth().as_ref() != Some(&image)
                    || self.engine.live_patch() != *live
                {
                    return Err("Instrument changed. Review the movement again.".into());
                }
                self.engine.play_lab_trajectory(&spec, panic, route)
            })?;
        self.mark_own_trajectory();
        if let Some(t) = self.engine.status().trajectory
            && t.name == name
        {
            run.start_ms = t.started_ms;
            self.lab.discovery.run = Some(run);
        }
        Ok(format!(
            "{name} · Play your keys. PANIC may leave the last values."
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use layers::tests::take;

    #[test]
    fn teach_dial_last_wake_belongs_to_this_observation_and_does_not_infer_missed_notes() {
        use ps3300_midi::engine::{GridSkip, WaitTiming};
        let span = Duration::from_secs(4);
        let mut event = GridSkip {
            age_ms: 800,
            late_ms: 21.,
            in_playback: true,
            before_wait: 1,
            places: 2,
            wait: Some(WaitTiming {
                requested_ms: 3.12,
                elapsed_ms: 10.75,
                after_return_ms: 0.25,
                audition: false,
                timer: None,
            }),
        };
        let report = last_wake(3, span, Some(event)).unwrap();
        for part in ["21.00 ms late", "1 of 2", "3.12 ms requested", "10.75 ms elapsed", "0.25 ms after return"] {
            assert!(report.contains(part), "{part} in {report}");
        }
        assert!(!report.contains("missed note"));
        assert!(last_wake(0, span, Some(event)).is_none());
        assert!(last_wake(1, span, Some(event)).is_none());
        assert!(last_wake(3, span, None).is_none());
        assert!(last_wake(3, Duration::from_millis(700), Some(event)).is_none());
        event.wait = None;
        let no_wait = last_wake(3, span, Some(event)).unwrap();
        assert!(no_wait.contains("No wait trace") && !no_wait.contains("requested"));
        event.in_playback = false;
        assert!(last_wake(3, span, Some(event)).is_none());
    }

    #[test]
    fn ensemble_lowers_before_strike_and_restores_after_individual_releases() {
        use ps3300_core::{cc::mixer, hardware::CcTarget};
        let mut base = HardwarePatch::default();
        for i in 0..3 {
            base.set(CcTarget::Mixer, mixer::CH_ON[i], 127);
            base.set(CcTarget::Mixer, mixer::CH_VOLUME[i], [22, 64, 105][i]);
        }
        for style in Gesture::ALL {
            let f = motion(
                &base,
                &[Vote::read(&take()).unwrap()],
                Design {
                    style,
                    cycles: 3,
                    ..Default::default()
                },
            )
            .unwrap();
            let g = ensemble(&f).unwrap();
            assert!(f.trajectory.unwrap().audition_notes.is_empty());
            let t = g.trajectory.unwrap();
            assert_eq!(t.audition_notes.len(), 6);
            for i in 0..3 {
                for j in [i, i + 3] {
                    assert_eq!(t.audition_notes[j].panel, Some(i as u8 + 1));
                }
            }
            let r = t.resolve(&g.patch).unwrap();
            assert_eq!(r.sample(0.), g.patch);
            assert_eq!(r.sample(1.), g.patch);
            for k in 10..=94 {
                for i in 0..3 {
                    let v = r.sample(k as f32 / 100.).mixer.channel_volume(i);
                    assert!(v <= 42.01 / 127. && v <= g.patch.mixer.channel_volume(i));
                }
            }
        }
    }

    #[test]
    fn off_grid_level_blocks_play_but_masking_the_panel_works() {
        use ps3300_core::{cc::mixer, hardware::CcTarget};
        let mut base = HardwarePatch::default();
        for cc in mixer::CH_VOLUME {
            base.set(CcTarget::Mixer, cc, 64);
        }
        base.set(CcTarget::Mixer, mixer::CH1_ON, 127);
        let mut image = ps3300_midi::sysex::ProgramImage::from_patch(&base);
        let picks = [Vote::read(&take()).unwrap()];
        let mut design = Design::default();
        let f = motion(&base, &picks, design).unwrap();
        let spec = f.trajectory.as_ref().unwrap();
        exact_motion(&image, &base, spec).unwrap();
        image.set_ten_bit(CcTarget::Mixer, mixer::CH_VOLUME[1], 517);
        assert!(
            exact_motion(&image, &base, spec)
                .unwrap_err()
                .contains("CENTER")
        );
        design.enabled[1] = false;
        let g = motion(&base, &picks, design).unwrap();
        exact_motion(&image, &base, g.trajectory.as_ref().unwrap()).unwrap();
        let test = with_test_key(&f, 0).unwrap();
        assert!(spec.audition_notes.is_empty());
        let preview = test.trajectory.unwrap();
        assert_eq!(preview.audition_notes.len(), 2);
        assert!(
            preview
                .audition_notes
                .iter()
                .all(|n| n.panel == Some(1) && n.notes == [60])
        );
        assert!(preview.release_notes_at_end);
        preview.resolve(&f.patch).unwrap();
        design.seconds = 9;
        assert!(with_test_key(&motion(&base, &picks, design).unwrap(), 0).is_err());
    }

    #[test]
    fn performance_styles_release_no_keys_respect_masks_and_never_raise_levels() {
        use ps3300_core::{
            cc::{mixer, panel},
            hardware::CcTarget,
        };
        let mut base = HardwarePatch::default();
        for i in 0..3 {
            base.set(CcTarget::Mixer, mixer::CH_VOLUME[i], 64);
            base.set(CcTarget::Panel(i as u8), panel::EM_SUSTAIN, 86);
            base.set(CcTarget::Panel(i as u8), panel::EM_RELEASE, 98);
        }
        let picks = [Vote::read(&take()).unwrap()];
        for style in Gesture::ALL {
            for reverse in [false, true] {
                for cycles in 1..=3 {
                    let opts = Design {
                        style,
                        cycles,
                        reverse,
                        enabled: [true, false, true],
                        ..Default::default()
                    };
                    let file = motion(&base, &picks, opts).unwrap();
                    let spec = file.trajectory.as_ref().unwrap();
                    assert_eq!(spec.keyframes.len(), 8 * cycles as usize + 1);
                    assert!(
                        !spec.release_notes_at_end
                            && spec.audition_notes.is_empty()
                            && spec.keyframes.iter().all(|f| f.note_events.is_empty())
                    );
                    let r = spec.resolve(&file.patch).unwrap();
                    let mut changed = false;
                    for n in 0..=96 {
                        let mut p = r.sample(n as f32 / 96.);
                        if n % (96 / cycles) == 0 {
                            assert_eq!(p, file.patch);
                        }
                        changed |= p != file.patch;
                        for i in [0usize, 2] {
                            let a = p.mixer.channel_volume(i);
                            let b = file.patch.mixer.channel_volume(i);
                            assert!(a <= b + 1e-6 && (b - a) * 127. <= 18.001);
                            if matches!(style, Gesture::Relay | Gesture::Orbit | Gesture::Arc) {
                                if i == 0 {
                                    p.mixer.ch1_volume = b
                                } else {
                                    p.mixer.ch3_volume = b
                                }
                            }
                            let q = &mut p.panels[i];
                            let orig = &file.patch.panels[i];
                            if matches!(style, Gesture::Arc | Gesture::Breath) {
                                assert!(
                                    q.em_sustain <= orig.em_sustain + 1e-6
                                        && q.em_release <= orig.em_release + 1e-6
                                );
                                q.em_sustain = orig.em_sustain;
                                q.em_release = orig.em_release;
                            }
                            if style == Gesture::Ripple {
                                q.cutoff = orig.cutoff
                            }
                        }
                        assert_eq!(p, file.patch);
                    }
                    assert!(changed);
                }
            }
        }
        assert!(
            motion(
                &base,
                &picks,
                Design {
                    enabled: [false; 3],
                    ..Default::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn feedback_promotes_neighbours_and_deduplicates_shapes() {
        let mut near = take();
        near.knobs.panels[2].cutoff = 0.4;
        let mut far = take();
        far.knobs.panels[2].cutoff = 0.7;
        far.explored.as_mut().unwrap().descriptors.centroid_hz = Some(7000.);
        let mut bad = take();
        bad.explored.as_mut().unwrap().descriptors.attack_ms = None;
        let entries = [take(), near, far.clone(), far, bad];
        let mut taste = Taste::default();
        assert_eq!(rank(&entries, &taste, false), [3, 1, 0]);
        let mut vote = Vote::read(&entries[0]).unwrap();
        taste.learn(vote);
        assert_eq!(rank(&entries, &taste, false)[0], 1);
        assert_eq!(rank(&entries, &taste, true)[0], 3);
        vote.like = false;
        taste.learn(vote);
        assert_eq!(taste.0.len(), 1);
        assert_eq!(rank(&entries, &taste, false)[0], 3);
    }

    #[test]
    fn local_feedback_survives_reload_and_resets() {
        let dir = std::env::temp_dir().join(format!(
            "discovery-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let mut t = Taste::load(&dir).unwrap();
        let mut v = Vote::read(&take()).unwrap();
        for i in 0..80 {
            v.shape[0] = i;
            t.learn(v);
        }
        t.save(&dir).unwrap();
        let saved = Taste::load(&dir).unwrap();
        assert_eq!(saved.0.len(), 64);
        assert_eq!(saved.0[0].shape[0], 79);
        Taste::default().save(&dir).unwrap();
        assert!(Taste::load(&dir).unwrap().0.is_empty());
        fs::write(dir.join("taste-v1.json"), b"{").unwrap();
        assert!(Taste::load(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ripple_round_trip_only_moves_cutoffs_within_depth_and_returns() {
        let base = HardwarePatch::default();
        for reverse in [false, true] {
            let file = motion(
                &base,
                &[Vote::read(&take()).unwrap()],
                Design {
                    style: Gesture::Ripple,
                    depth: 12,
                    seconds: 6,
                    reverse,
                    ..Default::default()
                },
            )
            .unwrap();
            let file: PresetFile = serde_json::from_str(&file.to_json()).unwrap();
            assert!(file.program_slot.is_none());
            let t = file.trajectory.unwrap();
            assert!(
                t.audition_notes.is_empty()
                    && !t.release_notes_at_end
                    && t.keyframes.iter().all(|f| f.note_events.is_empty())
            );
            let r = t.resolve(&file.patch).unwrap();
            assert_eq!(r.sample(0.), file.patch);
            assert_eq!(r.sample(1.), file.patch);
            let mut peaks = [0.; 3];
            for n in 0..=80 {
                let mut patch = r.sample(n as f32 / 80.);
                for (i, p) in patch.panels.iter_mut().enumerate() {
                    let diff = (p.cutoff - file.patch.panels[i].cutoff).abs() * 127.;
                    assert!(diff <= 12.001);
                    if diff > 11.999 {
                        peaks[i] = n as f32;
                    }
                    p.cutoff = file.patch.panels[i].cutoff;
                }
                assert_eq!(patch, file.patch);
            }
            assert_eq!(
                peaks,
                if reverse {
                    [50., 40., 30.]
                } else {
                    [30., 40., 50.]
                }
            );
        }
    }
}

// Audition a draft using the same guarded, transient transport as motion.
// Only copy the controls these tools own. Mixer levels can only fall.
pub(super) fn hear(
    live: &HardwarePatch,
    draft: &HardwarePatch,
    enabled: [bool; 3],
    label: &str,
) -> Result<PresetFile, String> {
    use ps3300_core::trajectory::{NoteAction, TrajectoryNoteEvent};
    let name = format!("Listen · {label}");
    let mut file = PresetFile::from_hardware(&name, "Temporary listening comparison", live);
    file.program_slot = None;
    let next = SemanticPatch::from_hardware(draft);
    let mut home = PartialSemanticPatch::default();
    let mut test = PartialSemanticPatch::default();
    let mut notes = vec![];
    for (i, on) in enabled.into_iter().enumerate() {
        if !on {
            continue;
        }
        let level = file.patch.mixer.channel_volume(i);
        if !file.patch.mixer.channel_on(i) || level < 0.05 {
            return Err(format!("Check the {} mixer switch and level.", UNITS[i]));
        }
        let a = &file.patch.panels[i];
        let b = &next.panels[i];
        home.mixer_mut().set_volume(i, level);
        test.mixer_mut().set_volume(
            i,
            (level * 0.5).min(if a.peak.max(b.peak) > 0.7 { 0.16 } else { 0.24 }),
        );
        macro_rules! copy_changes {($($field:ident),*)=>{$(
            if a.$field!=b.$field{
                home.panel_mut(i).$field=Some(a.$field);
                test.panel_mut(i).$field=Some(b.$field);
            }
        )*}}
        copy_changes!(
            cutoff,
            peak,
            expand,
            cutoff_mod_on,
            em_attack,
            em_decay,
            em_sustain,
            em_release,
            reso_1,
            reso_2,
            reso_3,
            reso_intensity,
            reso_mg2_mod_on,
            mg2_freq
        );
        notes.push(TrajectoryNoteEvent {
            time_norm: 0.15,
            notes: vec![60],
            velocity: 48,
            action: NoteAction::Hold,
            panel: Some(i as u8 + 1),
        });
    }
    if notes.is_empty() {
        return Err("Choose a panel first.".into());
    }
    for i in 0..notes.len() {
        notes.push(TrajectoryNoteEvent {
            time_norm: 0.55,
            action: NoteAction::Release,
            ..notes[i].clone()
        });
    }
    let spec = TrajectorySpec {
        name,
        duration_ms: 3000,
        keyframes: [
            (0., home.clone()),
            (0.1, test.clone()),
            (0.9, test),
            (1., home),
        ]
        .into_iter()
        .map(|(time_norm, patch_target)| TrajectoryKeyframe {
            time_norm,
            patch_target,
            easing: EasingCurve::Linear,
            note_events: vec![],
            physical: None,
        })
        .collect(),
        audition_notes: notes,
        release_notes_at_end: true,
    };
    spec.resolve(&file.patch).map_err(|e| e.to_string())?;
    file.trajectory = Some(spec);
    Ok(file)
}

#[test]
fn audition_preserves_pitch_protected_panels_and_releases_before_restoring() {
    let live = HardwarePatch::default();
    let mut draft = live.clone();
    for row in &mut draft.panels {
        row[pn::DLPF_CUTOFF as usize] = 23;
        row[pn::SG_FINE as usize] = 0;
    }
    for mask in 0..8u8 {
        let enabled = std::array::from_fn(|i| mask & (1 << i) != 0);
        let result = hear(&live, &draft, enabled, "test");
        if mask == 0 {
            assert!(result.is_err());
            continue;
        }
        let f = result.unwrap();
        assert!(f.program_slot.is_none());
        let t = f.trajectory.unwrap();
        let resolved = t.resolve(&f.patch).unwrap();
        assert_eq!(t.audition_notes.len(), 2 * mask.count_ones() as usize);
        for (i, on) in enabled.into_iter().enumerate() {
            let mid = resolved.sample(0.4);
            assert_eq!(mid.panels[i].fine_cents, f.patch.panels[i].fine_cents);
            assert!(mid.mixer.channel_volume(i) <= f.patch.mixer.channel_volume(i));
            let events: Vec<_> = t
                .audition_notes
                .iter()
                .filter(|n| n.panel == Some(i as u8 + 1))
                .collect();
            if on {
                assert_eq!(events.len(), 2);
                assert!(events[1].time_norm < 0.9);
                assert_eq!(
                    mid.to_hardware(Default::default()).panels[i][pn::DLPF_CUTOFF as usize],
                    23
                );
            } else {
                assert!(events.is_empty());
                assert_eq!(mid.panels[i], f.patch.panels[i]);
                assert_eq!(mid.mixer.channel_volume(i), f.patch.mixer.channel_volume(i));
            }
        }
        assert_eq!(resolved.sample(1.).to_hardware(live.metadata.clone()), live);
    }
}

#[test]
fn motion_works_before_any_measurements() {
    let live = HardwarePatch::default();
    for style in Gesture::ALL {
        let f = motion(
            &live,
            &[],
            Design {
                style,
                ..Default::default()
            },
        )
        .unwrap();
        let t = f.trajectory.as_ref().unwrap();
        assert!(t.audition_notes.is_empty());
        let r = t.resolve(&f.patch).unwrap();
        assert_eq!(r.sample(1.).to_hardware(live.metadata.clone()), live);
    }
}

#[test]
fn silent_arc_inspector_steps_through_three_cycles_without_starting_playback() {
    use egui_kittest::{Harness, kittest::Queryable};
    use ps3300_core::{cc::mixer, hardware::CcTarget};
    let mut live = HardwarePatch::default();
    live.set(CcTarget::Mixer, mixer::CH_VOLUME[0], 64);
    live.set(CcTarget::Mixer, mixer::CH_ON[0], 127);
    live.set(CcTarget::Mixer, mixer::CH_ON[2], 0);
    let design = Design {
        style: Gesture::Arc,
        cycles: 3,
        enabled: [true, false, true],
        ..Default::default()
    };
    let file = motion(&live, &[], design).unwrap();
    let resolved = file
        .trajectory
        .as_ref()
        .unwrap()
        .resolve(&file.patch)
        .unwrap();
    let mut h = Harness::new_ui_state(
        |ui, d: &mut Discovery| {
            inspect_motion(ui, &file.patch, &resolved, design, &mut d.motion_cursor)
        },
        Discovery::default(),
    );
    h.get_by_label("Unchanged");
    h.get_by_label("Mixer off or at zero");
    for n in 1..=24 {
        h.get_by_label("Next point").click();
        h.run_steps(3);
        assert_eq!(h.state().motion_cursor, n as f32 / 24.);
        assert!(h.state().play.is_none());
        if n == 3 {
            let v = resolved.sample(3. / 24.).mixer.channel_volume(0);
            assert!(v < 64. / 127.);
            h.get_by_label(&format!("level 64 to {:.0}", v * 127.));
        }
    }
    h.get_by_label("level 64 to 64");
    h.get_by_label("Previous point").click();
    h.run_steps(3);
    assert_eq!(h.state().motion_cursor, 23. / 24.);
    assert!(h.state().play.is_none());
}
