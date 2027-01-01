//! Two readings of one dial make a controls-only trajectory. A player
//! can opt in the same dial on each other panel, relative to its own home.
//! Marking, sketching and saving never send anything. Physical and on-screen
//! knob turns are still live edits. Marks end on leaving the page, changing
//! the dial, PANIC, a new sound or route, or an unrelated edit. No deferred
//! start or background listener. Explicit Play uses the normal Sound Lab
//! guard, trajectory, monitor and stop paths. Stopping can leave a dial partway.
use super::*;
use ps3300_core::{
    cc::{mixer, panel},
    hardware::CcTarget,
    semantic::PartialSemanticPatch,
    trajectory::{EasingCurve, TrajectoryKeyframe, TrajectorySpec},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Dial {
    #[default]
    Cutoff,
    R1,
    R2,
    R3,
}

impl Dial {
    const ALL: [Self; 4] = [Self::Cutoff, Self::R1, Self::R2, Self::R3];

    fn field(self) -> (u8, &'static str) {
        match self {
            Self::Cutoff => (panel::DLPF_CUTOFF, "Cutoff"),
            Self::R1 => (panel::RESO_1, "Resonator 1"),
            Self::R2 => (panel::RESO_2, "Resonator 2"),
            Self::R3 => (panel::RESO_3, "Resonator 3"),
        }
    }

    fn set(self, patch_target: &mut PartialSemanticPatch, unit: usize, value: u8) {
        let p = patch_target.panel_mut(unit);
        let v = Some(f32::from(value) / 127.);
        match self {
            Self::Cutoff => p.cutoff = v,
            Self::R1 => p.reso_1 = v,
            Self::R2 => p.reso_2 = v,
            Self::R3 => p.reso_3 = v,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Link {
    #[default]
    Stay,
    Follow,
    Opposite,
}

impl Link {
    fn displacement(self, delta: i16) -> i16 {
        match self {
            Self::Stay => 0,
            Self::Follow => delta,
            Self::Opposite => -delta,
        }
    }

    // Never silently clip the interval. The labels, rings and trajectory
    // all use the same signed displacement from the taught position.
    fn visit(self, unit: usize, home: u8, from: u8, to: u8) -> Result<Option<u8>, String> {
        let delta = i16::from(to) - i16::from(from);
        if self == Self::Stay {
            return Ok(None);
        }
        let steps = self.displacement(delta);
        let target = i16::from(home) + steps;
        if !(0..=127).contains(&target) {
            let direction = if steps < 0 { "down" } else { "up" };
            return Err(format!("{} needs {} steps {direction}. Choose Stay or shorten the move.", UNITS[unit], steps.abs()));
        }
        Ok(Some(target as u8))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Source {
    route: Destination,
    panics: u64,
    loaded: u64,
}

impl Source {
    fn read(engine: &Engine) -> Self {
        Self {
            route: Destination::read(engine),
            panics: engine.panic_count(),
            loaded: engine.read(|s| s.sounds_loaded),
        }
    }

    fn check(self, engine: &Engine) -> Result<(), String> {
        if self != Self::read(engine) || engine.program_change_pending().is_some() {
            return Err("Connection, program or PANIC changed. Mark A again.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Step {
    First,
    TurnBack(u8), // Captured A. The current position B becomes home.
    Sketch(u8),   // A stays home. B exists only in this editor.
}

impl Step {
    fn visit(self) -> Option<u8> {
        match self {
            Self::First => None,
            Self::TurnBack(v) | Self::Sketch(v) => Some(v),
        }
    }
}

type Endpoints = [Option<(u8, u8)>; 3];

pub(super) struct DialPlan {
    cc: u8,
    endpoints: Endpoints,
    cycles: u8,
}

impl DialPlan {
    // Play requires multi-channel mode. Each panel uses its own channel.
    // Count only accepted turn-then-home pairs in this playback's log.
    // A matching editor value alone gives no evidence of a round trip.
    pub(super) fn trips<'a>(
        &self,
        messages: impl Iterator<Item = (ps3300_midi::send_log::Outcome, Option<&'a [u8]>)>,
    ) -> (bool, String) {
        use ps3300_midi::send_log::Outcome;
        let mut last = [None; 3];
        let mut returning = [false; 3];
        let mut trips = [0usize; 3];
        let mut ok = true;
        for (outcome, bytes) in messages {
            if outcome != Outcome::Accepted {
                ok = false;
                continue;
            }
            let Some(&[status @ 0xb0..=0xb2, cc, v]) = bytes else { continue };
            if cc != self.cc {
                continue;
            }
            let i = usize::from(status - 0xb0);
            let Some((home, turn)) = self.endpoints[i] else { continue };
            ok &= (home.min(turn)..=home.max(turn)).contains(&v);
            last[i] = Some(v);
            if v == turn {
                returning[i] = true;
            } else if v == home && returning[i] {
                trips[i] += 1;
                returning[i] = false;
            }
        }
        let mut text = String::from("Port trips");
        for (i, &pair) in self.endpoints.iter().enumerate() {
            if let Some((home, _)) = pair {
                text.push_str(&format!(" · {} {}/{}", UNITS[i], trips[i], self.cycles));
                ok &= trips[i] == usize::from(self.cycles) && last[i] == Some(home);
            }
        }
        (ok, text)
    }
}

struct Marks {
    source: Source,
    home: HardwarePatch,
    step: Step,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Movement {
    from: u8,
    to: u8,
    cycles: u8,
    seconds: u64,
    links: [Link; 3],
}

impl Movement {
    // Offer a shorter sketch, never silently limit a follower or change a
    // position taught by hand. All selected panels keep the same interval.
    fn fit_sketch(&self, live: &HardwarePatch, unit: usize, dial: Dial) -> Option<u8> {
        let delta = i16::from(self.to) - i16::from(self.from);
        let mut steps = delta.abs();
        for (i, &link) in self.links.iter().enumerate() {
            if i == unit || link == Link::Stay {
                continue;
            }
            let home = i16::from(live.get(CcTarget::Panel(i as u8), dial.field().0));
            let room = if link.displacement(delta) < 0 { home } else { 127 - home };
            steps = steps.min(room);
        }
        (steps > 0 && steps < delta.abs()).then(|| (i16::from(self.from) + delta.signum() * steps) as u8)
    }

    // The plot needs just one eased coordinate. Leave resolving the full
    // patch and checking its round trip until the player clicks Save or Play.
    fn position(&self, time: f32) -> f32 {
        let t = time * f32::from(self.cycles);
        let phase = 1. - (t.fract() * 2. - 1.).abs();
        let amount = EasingCurve::EaseInOutCubic.apply(phase);
        f32::from(self.from) * (1. - amount) + f32::from(self.to) * amount
    }

    fn endpoints(&self, live: &HardwarePatch, unit: usize, dial: Dial) -> Result<Endpoints, String> {
        if self.from == self.to {
            return Err("Choose two different positions.".into());
        }
        let mut endpoints = [None; 3];
        for (i, pair) in endpoints.iter_mut().enumerate() {
            let home = live.get(CcTarget::Panel(i as u8), dial.field().0);
            if i == unit {
                if home != self.from {
                    return Err("Starting position changed. Mark A again.".into());
                }
                *pair = Some((home, self.to));
            } else if let Some(visit) = self.links[i].visit(i, home, self.from, self.to)? {
                *pair = Some((home, visit));
            }
        }
        Ok(endpoints)
    }

    fn file(&self, live: &HardwarePatch, unit: usize, dial: Dial) -> Result<PresetFile, String> {
        let endpoints = self.endpoints(live, unit, dial)?;
        let suffix = match endpoints.iter().flatten().count() {
            3 => " trio",
            2 => " duet",
            _ => "",
        };
        let name = format!("{} {}{suffix}", UNITS[unit], dial.field().1);
        let mut file = PresetFile::from_hardware(&name, "Each selected dial moves out and back. Play your own keys.", live);
        file.program_slot = None;
        file.category = "Trajectory".into();
        let steps = self.cycles * 2;
        let spec = TrajectorySpec {
            name,
            duration_ms: self.seconds * 1000,
            keyframes: (0..=steps)
                .map(|n| {
                    let mut patch_target = PartialSemanticPatch::default();
                    for (i, &pair) in endpoints.iter().enumerate() {
                        if let Some((home, visit)) = pair {
                            dial.set(&mut patch_target, i, if n % 2 == 0 { home } else { visit });
                        }
                    }
                    TrajectoryKeyframe {
                        time_norm: f32::from(n) / f32::from(steps),
                        easing: EasingCurve::EaseInOutCubic,
                        patch_target,
                        note_events: vec![],
                        physical: None,
                    }
                })
                .collect(),
            audition_notes: vec![],
            release_notes_at_end: false,
        };
        let resolved = spec.resolve(&file.patch).map_err(|e| e.to_string())?;
        let home = resolved.sample(0.).to_hardware(live.metadata.clone());
        if live.diff(&home).next().is_some() {
            return Err("The movement would round another setting. Check the starting sound.".into());
        }
        file.trajectory = Some(spec);
        Ok(file)
    }
}

pub(super) struct Lesson {
    unit: usize,
    dial: Dial,
    links: [Link; 3],
    marks: Option<Marks>,
    shown: Option<Source>,
    started: Option<(u64, Movement)>,
    cycles: u8,
    seconds: u64,
    message: String,
}

impl Default for Lesson {
    fn default() -> Self {
        Self {
            unit: 0,
            dial: Dial::Cutoff,
            links: [Link::Stay; 3],
            marks: None,
            shown: None,
            started: None,
            cycles: 1,
            seconds: 4,
            message: String::new(),
        }
    }
}

enum Action {
    Back,
    Play(Source, PresetFile, DialPlan, Movement),
    Save(PresetFile),
}

impl Lesson {
    fn value(&self, patch: &HardwarePatch) -> u8 {
        patch.get(CcTarget::Panel(self.unit as u8), self.dial.field().0)
    }

    fn clear(&mut self) {
        self.links = [Link::Stay; 3];
        self.marks = None;
        self.started = None;
        self.message.clear();
    }

    fn validate(&self, engine: &Engine, live: &HardwarePatch) -> Result<(), String> {
        let Some(m) = &self.marks else { return Ok(()) };
        m.source.check(engine)?;
        let mut expected = m.home.clone();
        if matches!(m.step, Step::First) {
            expected.set(CcTarget::Panel(self.unit as u8), self.dial.field().0, self.value(live));
        }
        if expected != *live {
            return Err("The sound changed outside this move. Mark A again.".into());
        }
        Ok(())
    }

    fn reading(&self, ui: &mut Ui, live: &HardwarePatch) {
        let unit = UNITS[self.unit];
        let label = self.dial.field().1;
        let value = self.value(live);
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(PANEL_COLORS[self.unit], RichText::new(format!("{unit}   {label}    {value} / 127")).monospace());
            for (i, &name) in UNITS.iter().enumerate() {
                if i != self.unit && self.links[i] == Link::Stay {
                    continue;
                }
                let reason = if live.get(CcTarget::Mixer, mixer::CH_ON[i]) < 64 {
                    "off"
                } else if live.get(CcTarget::Mixer, mixer::CH_VOLUME[i]) == 0 {
                    "level 0"
                } else {
                    continue;
                };
                ui.colored_label(PANEL_COLORS[i], format!("· {name} {reason}"))
                    .on_hover_text("This dial can move, but the mixer is closed. Play leaves the mixer alone.");
            }
        });
    }

    fn matches(&self, movement: Movement) -> bool {
        self.marks.as_ref().and_then(|m| m.step.visit()) == Some(movement.to)
            && self.cycles == movement.cycles
            && self.seconds == movement.seconds
            && self.links == movement.links
    }

    pub(super) fn progress(&self, ui: &mut Ui, live: &HardwarePatch, start: u64, progress: f32) {
        if let Some((id, plan)) = self.started && id == start {
            self.reading(ui, live);
            let (cc, label) = self.dial.field();
            for (i, link) in self.links.iter().enumerate() {
                if *link != Link::Stay {
                    let value = live.get(CcTarget::Panel(i as u8), cc);
                    ui.monospace(format!("{}   {label}    {value} / 127", UNITS[i]));
                }
            }
            if let Some(m) = &self.marks
                && let Ok(ends) = plan.endpoints(&m.home, self.unit, self.dial)
            {
                draw(ui, &plan, &ends, Some(progress));
            }
            ui.label("Play your keys now. The lines show the planned movement.");
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        live: &HardwarePatch,
        engine: &Engine,
        saving: bool,
        discovery: &discovery::Discovery,
    ) -> Option<Action> {
        let previous = self.shown.replace(Source::read(engine));
        let mut back = false;
        ui.horizontal(|ui| {
            ui.colored_label(KORG_ORANGE, RichText::new("TEACH A DIAL").strong());
            back = ui.button("Other movements").clicked();
            if self.marks.is_some() && ui.button("Reset marks").clicked() {
                self.clear();
            }
        });
        if back {
            return Some(Action::Back);
        }
        let selected = (self.unit, self.dial);
        ui.horizontal(|ui| {
            for (i, label) in UNITS.iter().enumerate() {
                ui.selectable_value(&mut self.unit, i, *label);
            }
        });
        ui.horizontal_wrapped(|ui| {
            for dial in Dial::ALL {
                ui.selectable_value(&mut self.dial, dial, dial.field().1);
            }
        });
        if selected != (self.unit, self.dial) {
            self.clear();
        }
        if let Err(why) = self.validate(engine, live) {
            self.clear();
            tracing::warn!(why, "cleared dial marks");
            self.message = why;
        }
        let value = self.value(live);
        let unit = UNITS[self.unit];
        let (cc, label) = self.dial.field();
        ui.separator();
        self.reading(ui, live);
        // Keep the last run and any refusal above the plot even in the
        // shortest window. Timing details expand beside the result.
        if !self.message.is_empty() {
            ui.colored_label(WARN_ORANGE, &self.message);
        }
        if let Some((start, last)) = self.started {
            if !self.matches(last) {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Use last move").on_hover_text("Bring back the last plan here without playing it.").clicked() {
                        if let Some(Marks { step: Step::Sketch(b), .. }) = &mut self.marks {
                            *b = last.to;
                        }
                        self.cycles = last.cycles;
                        self.seconds = last.seconds;
                        self.links = last.links;
                        self.message.clear();
                    }
                    let trips = if last.cycles == 1 { "trip" } else { "trips" };
                    ui.label(format!("Visit {} · {} s · {} {trips}", last.to, last.seconds, last.cycles));
                });
            } else if self.message.is_empty() {
                discovery.show_result(ui, start);
            }
        } else if self.message.is_empty() {
            ui.label(match self.dial {
                Dial::Cutoff => "Raise cutoff to let more high frequencies through.",
                _ => "Move one peak to change the vowel color. Low Intensity can hide the effect.",
            });
        }
        let Some(m) = &mut self.marks else {
            ui.label("Look for the cyan ring on the panel. Mark this position, then turn the knob or sketch a second position here.");
            ui.label("Marks are silent. Turning the panel knob changes your live sound.");
            if ui.button("Mark A").clicked() {
                self.message.clear();
                if let Some(source) = previous
                    && engine.read(|s| s.stopped_patch()) == *live
                    && source.check(engine).is_ok()
                {
                    self.marks = Some(Marks { source, home: live.clone(), step: Step::First });
                } else {
                    self.message = "The sound or connection changed. Wait for it to settle and mark A again.".into();
                    tracing::warn!("dial mark refused while the sound changed");
                }
            }
            return None;
        };
        let (to, sketch) = match &mut m.step {
            Step::First => {
                let a = m.home.get(CcTarget::Panel(self.unit as u8), cc);
                ui.label(format!(
                    "A is at {a}. Turn only {label} on {unit}, then mark B. The movement will start and end at B."
                ));
                ui.label("To leave your patch alone, keep the dial at A and sketch B instead.");
                ui.horizontal(|ui| {
                    if ui.add_enabled(a != value, egui::Button::new("Mark B")).clicked() {
                        m.home = live.clone();
                        m.step = Step::TurnBack(a);
                    }
                    if ui.add_enabled(a == value, egui::Button::new("Sketch B")).clicked() {
                        m.step = Step::Sketch(if a > 63 { a - 24 } else { a + 24 });
                    }
                });
                return None;
            }
            Step::TurnBack(a) => (*a, false),
            Step::Sketch(b) => {
                ui.add(egui::Slider::new(b, 0..=127).text("B · silent sketch"));
                (*b, true)
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::Slider::new(&mut self.seconds, 3..=30).text("Total seconds"));
            ui.label("Trips");
            for n in 1..=3 {
                ui.selectable_value(&mut self.cycles, n, n.to_string());
            }
        });
        if value == to {
            ui.label("Move B away from A first.");
            return None;
        }
        let (start, turn) = if sketch { ("A", "B") } else { ("B", "A") };
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(VFD_CYAN, format!("Start {start} {value}"));
            ui.label("/");
            ui.colored_label(KORG_ORANGE, format!("Visit {turn} {to}"));
            ui.label("/");
            ui.colored_label(VFD_CYAN, format!("Return {start} {value}"));
        });
        for (i, link) in self.links.iter_mut().enumerate() {
            if i == self.unit {
                continue;
            }
            let home = live.get(CcTarget::Panel(i as u8), cc);
            ui.horizontal(|ui| {
                ui.add_sized([54., 20.], egui::Label::new(UNITS[i]));
                let before = *link;
                ui.selectable_value(link, Link::Stay, "Stay").on_hover_text("Leave this panel alone.");
                ui.selectable_value(link, Link::Follow, "Follow")
                    .on_hover_text(format!("Move {label} as far as {unit} in the same direction."));
                ui.selectable_value(link, Link::Opposite, "Opposite")
                    .on_hover_text(format!("Move {label} as far as {unit} in the opposite direction."));
                if *link != before {
                    self.message.clear();
                }
                match link.visit(i, home, value, to) {
                    Ok(Some(end)) => {
                        ui.colored_label(VFD_CYAN, format!("{home} to {end} and back"));
                    }
                    Ok(None) => {
                        ui.label(format!("Stays at {home}"));
                    }
                    Err(_) => {
                        ui.colored_label(KORG_ORANGE, "Out of range");
                    }
                }
            });
        }
        let movement = Movement { from: value, to, cycles: self.cycles, seconds: self.seconds, links: self.links };
        let ends = movement.endpoints(live, self.unit, self.dial);
        let mut blocked = None;
        if let Ok(points) = &ends {
            draw(ui, &movement, points, None);
            // Play checks the worker image again at dispatch. Saving a
            // MIDI-resolution copy does not write to the instrument.
            if let Some(image) = engine.image_on_synth() {
                for (i, &point) in points.iter().enumerate() {
                    let Some((home, _)) = point else { continue };
                    let target = CcTarget::Panel(i as u8);
                    if !image.holds(target, cc, home) {
                        blocked = Some(format!("Waiting for {} {label} to settle.", UNITS[i]));
                        ui.ctx().request_repaint_after(Duration::from_millis(60));
                        break;
                    }
                    if let Some(raw) = image.ten_bit(target, cc)
                        && raw != ps3300_core::codec::cc_to_ten_bit(home)
                    {
                        let fix = if i == self.unit { "Choose another dial." } else { "Choose Stay." };
                        blocked = Some(format!("{} {label} has a fine setting ({raw}/1023). {fix}", UNITS[i]));
                        break;
                    }
                }
            }
        } else if sketch && let Some(end) = movement.fit_sketch(live, self.unit, self.dial) {
            let steps = value.abs_diff(end);
            ui.add_space(10.);
            let unit = if steps == 1 { "step" } else { "steps" };
            ui.label(format!("Use the same {steps} {unit} on each panel. Set B to {end}."));
            let button = format!("Fit to {steps} {unit}");
            if ui.button(button).clicked() {
                m.step = Step::Sketch(end);
                self.message.clear();
            }
            ui.add_space(10.);
        } else {
            ui.add_space(PLOT_HEIGHT);
        }
        if let Some(why) = ends.as_ref().err().or(blocked.as_ref()) {
            ui.colored_label(KORG_ORANGE, why);
        } else {
            ui.label("Release keys to start, then play along. PANIC can stop mid-move.");
        }
        let (mut play, mut save) = (false, false);
        ui.horizontal_wrapped(|ui| {
            play = ui.add_enabled(ends.is_ok() && blocked.is_none(), egui::Button::new(RichText::new("Play movement").color(VFD_CYAN))).clicked();
            save = ui.add_enabled(!saving && ends.is_ok(), egui::Button::new("Save movement")).clicked();
        });
        ui.label("Save keeps the full patch and the movement on this Mac, at MIDI resolution.");
        if !play && !save {
            return None;
        }
        match movement.file(live, self.unit, self.dial) {
            Ok(file) if play => Some(Action::Play(m.source, file, DialPlan { cc, endpoints: ends.ok()?, cycles: self.cycles }, movement)),
            Ok(file) => Some(Action::Save(file)),
            Err(why) => {
                tracing::warn!(why, "could not prepare the dial movement");
                self.message = why;
                None
            }
        }
    }
}

const PLOT_HEIGHT: f32 = 76.;

fn draw(ui: &mut Ui, movement: &Movement, ends: &Endpoints, progress: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), PLOT_HEIGHT), egui::Sense::hover());
    let count = ends.iter().flatten().count() as f32;
    let width = (rect.width() + 4.) / count;
    let mut x = rect.left();
    for (i, &pair) in ends.iter().enumerate() {
        let Some((from, to)) = pair else { continue };
        let lane = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width - 4., PLOT_HEIGHT));
        let curve = Movement { from, to, ..*movement };
        draw_panel(ui, lane, UNITS[i], &curve, progress);
        x += width;
    }
}

fn draw_panel(ui: &mut Ui, rect: egui::Rect, unit: &str, movement: &Movement, progress: Option<f32>) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3., egui::Color32::from_gray(16));
    painter.text(egui::pos2(rect.center().x, rect.top() + 10.), Align2::CENTER_CENTER,
        unit, FontId::monospace(11.), SILK_SOFT);
    let mut inset = rect.shrink(8.);
    inset.min.y += 14.;
    let points: Vec<_> = (0..=96)
        .map(|j| {
            let t = j as f32 / 96.;
            let value = movement.position(t) / 127.;
            egui::pos2(inset.left() + inset.width() * t, inset.bottom() - inset.height() * value)
        })
        .collect();
    painter.hline(inset.x_range(), points[0].y, egui::Stroke::new(1., egui::Color32::from_gray(74)));
    let steps = usize::from(movement.cycles) * 2;
    for i in 0..=steps {
        let point = points[i * 96 / steps];
        painter.circle_filled(point, 3.5, if i % 2 == 0 { VFD_CYAN } else { KORG_ORANGE });
    }
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.6, VFD_CYAN)));
    if let Some(t) = progress {
        let x = inset.left() + inset.width() * t.clamp(0., 1.);
        painter.vline(x, inset.y_range(), egui::Stroke::new(1.4, SILK_SOFT));
    }
}

impl Ps3300App {
    // Use the original positions even as the live pointers travel.
    pub(in crate::app) fn taught_dial(&self, target: CcTarget, cc: u8) -> Option<(Option<u8>, Option<u8>)> {
        let lesson = &self.lab.lesson;
        if !self.lab.open
            || self.lab.page != Page::Teach
            || cc != lesson.dial.field().0
        {
            return None;
        }
        let CcTarget::Panel(panel) = target else { return None };
        let unit = usize::from(panel);
        let Some(m) = &lesson.marks else { return (unit == lesson.unit).then_some((None, None)) };
        let visit = m.step.visit();
        let from = lesson.value(&m.home);
        if unit == lesson.unit {
            return Some((Some(from), visit));
        }
        let link = lesson.links.get(unit)?;
        let home = m.home.get(target, cc);
        let point = link.visit(unit, home, from, visit?).ok()??;
        Some((Some(home), Some(point)))
    }

    pub(super) fn teach_dial(&mut self, ui: &mut Ui, live: &HardwarePatch) {
        let result = match self.lab.lesson.show(ui, live, &self.engine, self.lab.saving.is_some(), &self.lab.discovery) {
            Some(Action::Back) => {
                self.lab.discovery.focus_motion = true;
                self.lab.open_discover();
                return;
            }
            Some(Action::Save(file)) => save_local(ui, &self.library, file).map(|rx| {
                self.lab.saving = Some(rx);
                String::new()
            }),
            Some(Action::Play(source, file, plan, movement)) => {
                self.perform_motion_if(live, file, |engine| source.check(engine)).map(|_| {
                    self.lab.lesson.started = self.lab.discovery.observe_dials(plan).map(|start| (start, movement));
                    String::new()
                })
            }
            None => return,
        };
        self.lab.lesson.message = result.unwrap_or_else(|why| {
            tracing::warn!(why, "dial movement refused");
            why
        });
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::{EngineConfig, sysex::ProgramImage};

    #[test]
    fn teach_dial_all_panels_trips_and_directions_match_the_plot() {
        for unit in 0..3 {
            let target = CcTarget::Panel(unit as u8);
            for dial in Dial::ALL {
                let cc = dial.field().0;
                for cycles in 1..=3 {
                    for (from, to) in [(0, 127), (121, 9), (63, 64)] {
                        let mut live = HardwarePatch::default();
                        live.set(target, cc, from);
                        let movement = Movement { from, to, cycles, seconds: 7, links: [Link::Stay; 3] };
                        let file = movement.file(&live, unit, dial).unwrap();
                        assert!(file.program_slot.is_none() && file.note_swoop.is_none());
                        let spec = file.trajectory.unwrap();
                        assert!(spec.audition_notes.is_empty() && !spec.release_notes_at_end);
                        assert!(spec.keyframes.iter().all(|k| k.note_events.is_empty()));
                        assert_eq!(spec.duration_ms, 7000);
                        assert_eq!(spec.keyframes.len(), usize::from(cycles) * 2 + 1);
                        let resolved = spec.resolve(&file.patch).unwrap();
                        for j in 0..=96 {
                            let t = j as f32 / 96.;
                            let sample = resolved.sample(t).to_hardware(live.metadata.clone());
                            let v = sample.get(target, cc);
                            assert!((movement.position(t) - f32::from(v)).abs() < 0.501);
                            assert!(sample.diff(&live).all(|(p, c, _)| (p, c) == (target, cc)));
                            assert!((from.min(to)..=from.max(to)).contains(&v));
                            let leg = 48 / cycles;
                            if j % leg == 0 {
                                assert_eq!(v, if j / leg % 2 == 0 { from } else { to });
                            }
                        }
                        let mut image = ProgramImage::from_patch(&live);
                        assert!(discovery::exact_motion(&image, &live, &spec).is_ok());
                        image.set_ten_bit(target, cc, ps3300_core::codec::cc_to_ten_bit(from) ^ 1);
                        assert!(discovery::exact_motion(&image, &live, &spec).is_err());
                    }
                }
            }
        }
    }

    #[test]
    fn teach_dial_trips_require_the_requested_turn_then_home_on_each_output() {
        use ps3300_midi::send_log::Outcome::{Accepted, Demo, NoPort, Refused};
        let plan = DialPlan { cc: 51, endpoints: [Some((42, 77)), None, Some((90, 43))], cycles: 2 };
        let trip = [[0xB0, 51, 77], [0xB2, 51, 43], [0xB0, 51, 42], [0xB2, 51, 90]];
        let mut messages: Vec<_> = trip.iter().chain(&trip).map(|m| (Accepted, Some(m.as_slice()))).collect();
        let inspect = |packets: &[_]| plan.trips(packets.iter().copied());
        assert_eq!(inspect(&messages), (true, "Port trips · LEFT 2/2 · RIGHT 2/2".into()));
        for fault in [Demo, NoPort, Refused] {
            let mut bad = messages.clone();
            bad[5].0 = fault;
            assert!(!inspect(&bad).0);
        }
        messages.push((Accepted, Some(&[0xB2, 51, 89])));
        assert!(!inspect(&messages).0, "a later change overrides the return");
        messages.pop();
        messages[4].1 = Some(&[0xB0, 52, 77]);
        assert_eq!(inspect(&messages), (false, "Port trips · LEFT 1/2 · RIGHT 2/2".into()));
        messages[4].1 = Some(&[0xB1, 51, 77]);
        assert!(!inspect(&messages).0);
        messages[4].1 = Some(&[0xB0, 51, 76]);
        assert!(!inspect(&messages).0, "coming home without a turn is not a trip");
    }

    #[test]
    fn teach_dial_never_shortens_a_link_to_fit_the_other_panel() {
        for (from, to, link, home) in [(20, 40, Link::Follow, 108), (90, 70, Link::Follow, 19),
                                       (20, 40, Link::Opposite, 19), (90, 70, Link::Opposite, 108)] {
            let mut patch = HardwarePatch::default();
            patch.set(CcTarget::Panel(0), panel::RESO_1, from);
            patch.set(CcTarget::Panel(2), panel::RESO_1, home);
            let plan = Movement { from, to, cycles: 2, seconds: 5, links: [Link::Stay, Link::Stay, link] };
            assert!(plan.file(&patch, 0, Dial::R1).is_err());
            assert_eq!(plan.fit_sketch(&patch, 0, Dial::R1), Some(if from < to { 39 } else { 71 }));
            patch.set(CcTarget::Panel(2), panel::RESO_1, if home == 108 { 127 } else { 0 });
            assert_eq!(plan.fit_sketch(&patch, 0, Dial::R1), None);
            let edge = if home == 108 { 107 } else { 20 };
            patch.set(CcTarget::Panel(2), panel::RESO_1, edge);
            assert_eq!(plan.fit_sketch(&patch, 0, Dial::R1), None);
            let file = plan.file(&patch, 0, Dial::R1).unwrap();
            let spec = file.trajectory.unwrap();
            let motion = spec.resolve(&file.patch).unwrap();
            let mut fine = ProgramImage::from_patch(&patch);
            fine.set_ten_bit(CcTarget::Panel(1), panel::RESO_1, 517);
            assert!(discovery::exact_motion(&fine, &patch, &spec).is_ok());
            fine.set_ten_bit(CcTarget::Panel(2), panel::RESO_1, ps3300_core::codec::cc_to_ten_bit(edge) ^ 1);
            assert!(discovery::exact_motion(&fine, &patch, &spec).is_err());
            for n in 0..=4 {
                let sample = motion.sample(n as f32 / 4.).to_hardware(patch.metadata.clone());
                let mut expected = patch.clone();
                if n % 2 == 1 {
                    expected.set(CcTarget::Panel(0), panel::RESO_1, to);
                    expected.set(CcTarget::Panel(2), panel::RESO_1, if edge == 107 { 127 } else { 0 });
                }
                assert_eq!(sample, expected);
            }
        }
    }

    #[test]
    fn teach_dial_no_other_knob_may_move_and_both_ends_lock_after_marking() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let home = engine.live_patch();
        let mut lesson = Lesson {
            marks: Some(Marks { source: Source::read(&engine), home: home.clone(), step: Step::First }),
            ..Lesson::default()
        };
        let mut turned = home.clone();
        let other = lesson.value(&home) ^ 32;
        turned.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, other);
        assert!(lesson.validate(&engine, &turned).is_ok());
        let mut stray = turned.clone();
        let right = CcTarget::Panel(2);
        stray.set(right, panel::DLPF_CUTOFF, stray.get(right, panel::DLPF_CUTOFF) ^ 1);
        assert!(lesson.validate(&engine, &stray).is_err());
        for step in [Step::Sketch(other), Step::TurnBack(other)] {
            lesson.marks.as_mut().unwrap().step = step;
            assert!(lesson.validate(&engine, &home).is_ok());
            assert!(lesson.validate(&engine, &turned).is_err());
        }
    }

    #[test]
    fn teach_dial_identical_patch_after_load_or_reconnect_still_retires_marks() {
        let offline = || Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let first = offline();
        let next = offline();
        let source = Source::read(&first);
        assert!(source.check(&first).is_ok());
        assert_eq!(first.live_patch(), next.live_patch());
        assert!(source.check(&next).is_err());
        let home = first.live_patch();
        first.write(|s| s.load_patch("Same values", home));
        assert!(source.check(&first).is_err());
    }
}
