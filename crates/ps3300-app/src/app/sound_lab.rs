//! An auxiliary instrument window. Browsing, matching, and adjusting a variation
//! are local until the musician explicitly applies the preview.
use super::*;
use ps3300_core::{
    atlas::{AtlasEntry, AtlasRead, AtlasStore},
    semantic::SemanticPatch,
    sound_match::SoundTarget,
};
use std::sync::mpsc::{self, Receiver};
use super::voices::PANEL_COLORS;

mod sweep;
mod monitor;
mod idea;
mod layers;
mod discovery;
mod teach;
mod instrument;
mod drift;
mod find;
mod home_short;
#[cfg(test)]
mod own_sound;
pub(super) use find::Goal;

pub(super) const IDEA_SHORTCUT: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT), Key::I);

const UNITS: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

/// A part of the app that a page needs did not start or has ended.
const NOT_RUNNING: &str = "The app could not start this. Quit it and open it again.";
/// There is no copy yet of what the synth holds.
const NOT_READ: &str = "The app has not read your sound from the synth yet. Wait a moment, or press PULL.";

// One row per control the Panels preview can touch, in instrument order.
const PANEL_EDITS: [(u8, &str); 9] = [
    (pn::SG_FINE, "FINE"),
    (pn::DLPF_CUTOFF, "CUTOFF"),
    (pn::DLPF_PEAK, "PEAK"),
    (pn::DLPF_EXPAND, "EXPAND"),
    (pn::EM_ATTACK, "ATTACK"),
    (pn::EM_DECAY, "DECAY"),
    (pn::EM_SUSTAIN, "SUSTAIN"),
    (pn::EM_RELEASE, "RELEASE"),
    (pn::RESO_INT, "RESO INT"),
];

#[derive(Default, PartialEq, Copy, Clone)]
enum Page {
    Find,
    Instrument,
    Discover,
    Teach,
    Idea,
    PinPad(PadOrigin),
    Measure,
    #[default]
    Panels,
    Map,
    Monitor,
}

// The same silent layout opens from the Find dock and the Sound idea editor.
#[derive(PartialEq, Copy, Clone)]
enum PadOrigin {
    MySynth,
    Ideas,
}

impl PadOrigin {
    fn page(self) -> Page {
        match self {
            Self::MySynth => Page::Find,
            Self::Ideas => Page::Idea,
        }
    }
}

// Positive log axes. Add 10 ms to attack so an instant attack is plottable.
#[derive(Clone, Copy)]
struct Plot {
    hz: [f32; 2],
    time: [f32; 2],
}

impl Default for Plot {
    fn default() -> Self {
        Self {
            hz: [50., 12000.],
            time: [10., 2010.],
        }
    }
}

impl Plot {
    fn fit(points: impl Iterator<Item = (f32, f32)>) -> Self {
        let mut hz = [f32::INFINITY, 0.0f32];
        let mut time = hz;
        for (x, y) in points {
            hz = [hz[0].min(x), hz[1].max(x)];
            time = [time[0].min(y + 10.), time[1].max(y + 10.)];
        }
        if !hz[0].is_finite() {
            return Self::default();
        }
        let pad = |[lo, hi]: [f32; 2], min: f32, max: f32| {
            let margin = (hi / lo).powf(0.07).max(1.05);
            [
                (lo / margin).clamp(min, max / 1.05),
                (hi * margin).clamp(min * 1.05, max),
            ]
        };
        Self {
            hz: pad(hz, 50., 12000.),
            time: pad(time, 10., 120010.),
        }
    }

    fn fraction([lo, hi]: [f32; 2], value: f32) -> f32 {
        ((value / lo).ln() / (hi / lo).ln()).clamp(0., 1.)
    }

    fn read([lo, hi]: [f32; 2], fraction: f32) -> f32 {
        (lo * (hi / lo).powf(fraction.clamp(0., 1.))).clamp(lo, hi)
    }
}

// A moved parameter identifies a source unit, even if several units played.
// Do not infer a source from the region name or from the patch's mute switches.
fn source_unit(point: &ps3300_core::atlas::Explored) -> Option<usize> {
    let mut fields = point.moved.keys().map(|s| s.split_once('.').map(|p| p.0));
    let first = fields.next()??;
    let i = ["panel_1", "panel_2", "panel_3"]
        .iter()
        .position(|s| *s == first)?;
    fields.all(|s| s == Some(first)).then_some(i)
}

// Compare saved settings, never infer an octave response from the knob curves.
// The model identity is not a serial number. Atlas data cannot prove the route.
fn octave_rows(take: &AtlasEntry, entries: &[AtlasEntry]) -> Vec<String> {
    let Some(x) = &take.explored else {
        return Vec::new();
    };
    if source_unit(x).is_none() || x.descriptors.verdict != "ok" {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for key in [x.key.checked_sub(12), x.key.checked_add(12)]
        .into_iter()
        .flatten()
    {
        let best = entries
            .iter()
            .filter_map(|e| {
                let y = e.explored.as_ref()?;
                if y.key != key
                    || y.hold_ms != x.hold_ms
                    || y.descriptors.verdict != "ok"
                    || e.unit != take.unit
                    || y.moved != x.moved
                    || e.knobs != take.knobs
                {
                    return None;
                }
                Some((
                    y.run_started_unix_ms,
                    y.take,
                    y.descriptors.centroid_hz?,
                    y.descriptors.attack_ms?,
                ))
            })
            .max_by_key(|v| (v.0, v.1));
        if let Some((_, _, hz, ms)) = best {
            rows.push(format!(
                "Key {key}   {hz:.0} Hz centroid   {ms:.0} ms attack"
            ));
        }
    }
    rows
}

#[derive(Default)]
struct MapCache {
    key: Option<(SoundTarget, String)>,
    points: Vec<(f32, f32)>,
    nearest: Vec<AtlasEntry>,
    octave: Option<(String, Vec<String>)>,
    total: usize,
}

type ProfileResult = Result<(ps3300_core::drift::DriftReport, usize), String>;
type ProfileRead = Receiver<ProfileResult>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Envelope {
    Keep,
    AttackRelease,
    Full,
}

// Keep the destination the musician saw, even across a reconnect to the same port.
// Connection status can settle a frame after the worker retires the old route.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Destination {
    route: u64,
    label: &'static str,
}

impl Destination {
    fn read(engine: &Engine) -> Self {
        let route = engine.route_generation();
        let label = if !engine.worker_status().alive {
            "Apply locally (MIDI unavailable)"
        } else {
            match engine.connection_status() {
                ConnectionStatus::Disconnected => "Apply offline",
                #[cfg(test)]
                ConnectionStatus::Connected { port_name } if port_name == ps3300_midi::engine::DEMO_PORT => "Apply to test device",
                ConnectionStatus::SingleChannelWarning { .. } => "Apply to PS-3300 (check MIDI mode)",
                ConnectionStatus::Connected { .. } => "Apply to PS-3300",
            }
        };
        Self { route, label }
    }
}

pub(super) struct Lab {
    pub(super) profiles: Option<ps3300_core::profile::ProfileStore>,
    destination: Option<Destination>,
    sketch: idea::Sketch,
    focus_phrase: bool,
    pin_pad: Option<Box<idea::xy::Pad>>,
    idea_source: Option<[Envelope; 3]>,
    reviewed: Option<ps3300_mcp::idea::Invitation>,
    remix: Option<idea::Remix>,
    sweep: sweep::Sweep,
    tracker: drift::Drift,
    finder: find::Finder,
    monitor: monitor::Monitor,
    instrument: instrument::Model,
    discovery: discovery::Discovery,
    lesson: teach::Lesson,
    layers: layers::Layers,
    cache: MapCache,
    plot: Plot,
    fit: bool,
    from_unit: Option<usize>,
    profile: Option<(u64, ProfileRead)>,
    drift: Option<(u64, ProfileResult)>,
    corner: Option<usize>,
    pub(super) open: bool,
    page: Page,
    active: [bool; 3],
    cutoff: f32,
    width: f32,
    rise: f32,
    blend: f32,
    source: Option<(String, SemanticPatch)>,
    target: SoundTarget,
    store: AtlasStore,
    measured: Option<sweep::MeasuredRun>,
    atlas: Option<AtlasRead>,
    saving: Option<Receiver<Result<String, String>>>,
    pending: Option<Receiver<Result<AtlasRead, String>>>,
    error: Option<String>,
    same_key: bool,
    key: u8,
    filter: String,
    favorites: [Option<SemanticPatch>; 2],
}

impl Default for Lab {
    fn default() -> Self {
        Self::at(None)
    }
}

impl Lab {
    pub(super) fn at(data_dir: Option<&std::path::Path>) -> Self {
        let profiles = data_dir.map(|d| ps3300_core::profile::ProfileStore::new(d.join("profiles")));
        Self {
            profiles: profiles.clone(),
            destination: None,
            sketch: idea::Sketch::new(),
            focus_phrase: false,
            pin_pad: None,
            idea_source: None,
            reviewed: None,
            remix: None,
            sweep: Default::default(),
            tracker: Default::default(),
            finder: find::Finder::at(data_dir, profiles.clone()),
            monitor: Default::default(),
            instrument: instrument::Model::with_profiles(profiles),
            discovery: Default::default(),
            lesson: Default::default(),
            layers: Default::default(),
            cache: Default::default(),
            plot: Plot::default(),
            fit: true,
            from_unit: None,
            profile: None,
            drift: None,
            corner: None,
            open: false,
            page: Page::Panels,
            active: [true, false, true],
            cutoff: 0.,
            width: 0.,
            rise: 0.,
            blend: 1.,
            source: None,
            target: SoundTarget {
                centroid_hz: Some(800.),
                attack_ms: Some(60.),
                ..Default::default()
            },
            store: AtlasStore::new(data_dir.map(|d| d.join("atlas"))),
            measured: None,
            atlas: None,
            saving: None,
            pending: None,
            error: None,
            same_key: false,
            key: 60,
            filter: String::new(),
            favorites: Default::default(),
        }
    }
}

/// The window itself scrolls. Keep all three panels aligned in that one
/// scroll area so a second viewport never hides the other two panels.
fn panel_changes(ui: &mut Ui, preview: &HardwarePatch, live: &HardwarePatch) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.;
        let heading = format!("{:<14}{:>9}{:>9}{:>9}", "LIVE → PREVIEW", UNITS[0], UNITS[1], UNITS[2]);
        ui.label(RichText::new(heading).monospace().color(VFD_CYAN));
        for (cc, label) in PANEL_EDITS {
            let edits = [0, 1, 2].map(|i| {
                let panel = CcTarget::Panel(i);
                let (before, after) = (live.get(panel, cc), preview.get(panel, cc));
                (before != after).then(|| format!("{before:>3}→{after:>3}"))
            });
            if edits.iter().any(Option::is_some) {
                let [left, center, right] = edits.each_ref().map(|v| v.as_deref().unwrap_or("·"));
                let row = format!("{label:<14}{left:>9}{center:>9}{right:>9}");
                ui.label(RichText::new(row).monospace().strong())
                    .on_hover_text("MIDI values from 0 to 127. A dot means this panel stays unchanged.");
            }
        }
    });
}

fn control_diff(ui: &mut Ui, preview: &HardwarePatch, live: &HardwarePatch) {
    for (target, cc, value) in preview.diff(live) {
        let (unit, fields) = match target {
            CcTarget::Panel(i) => (UNITS[usize::from(i)], ps3300_core::semantic::PANEL_FIELDS),
            CcTarget::Mixer => ("MIXER", ps3300_core::semantic::MIXER_FIELDS),
        };
        let label = fields
            .iter()
            .find(|f| f.cc.contains(&cc))
            .map_or("CC", |f| f.label);
        ui.monospace(format!(
            "{:6}   {:14}  {:>3}  →  {:>3}",
            unit,
            label,
            live.get(target, cc),
            value
        ));
    }
}

/// Use the same face, thumbwheel, fine adjustment and reset gestures as the instrument.
fn dial(ui: &mut Ui, label: &str, value: &mut f32, scale: f32, bipolar: bool, reset: u8) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(91., 93.), Sense::click_and_drag());
    let center = rect.center();
    let fraction = if bipolar {
        (*value / scale + 1.) * 0.5
    } else {
        *value / scale
    };
    let raw = (fraction * 127.).round() as u8;
    if let Some(edit) = widgets::handle_drag(ui, &response, raw, reset) {
        *value = if bipolar {
            (edit.value as f32 - 64.) * scale / if edit.value < 64 { 64. } else { 63. }
        } else {
            edit.value as f32 * scale / 127.
        };
    }
    let pen = panel_pen::Pen {
        overview: false,
        painter: ui.painter().clone(),
        origin: center,
        ps: 1.,
        s: 0.86,
        dx: 0.,
        dy: 0.,
    };
    let scale_type = if bipolar {
        panel_pen::Dial::Bipolar
    } else {
        panel_pen::Dial::Ticks
    };
    pen.knob_face(
        0.,
        0.,
        19.,
        fraction,
        scale_type,
        None,
        response.hovered() || response.dragged(),
    );
    let text = if bipolar {
        format!("{:+.0}%", *value * 100.)
    } else if scale > 1. {
        format!("±{:.1} ct", *value)
    } else {
        format!("{:.0}%", *value * 100.)
    };
    for (dy, s, color) in [
        (-40., label, panel_pen::SILK),
        (39., text.as_str(), VFD_CYAN),
    ] {
        ui.painter().text(
            center + Vec2::new(0., dy),
            Align2::CENTER_CENTER,
            s,
            FontId::monospace(11.),
            color,
        );
    }
    response.widget_info(|| WidgetInfo::labeled(Role::Slider, ui.is_enabled(), label));
    response.on_hover_text(format!("{label}   {text}\nDrag vertically or turn the wheel. Shift for fine steps. Double-click to reset."));
}

impl Lab {
    /// Stage has the window, and nothing of Sound Lab is drawn.
    pub(super) fn rest(&mut self) {
        self.finder.rest_unless_shown(false);
    }

    pub(super) fn open_discover(&mut self) {
        self.open = true;
        self.page = Page::Discover;
        self.load();
    }

    pub(super) fn open_measure(&mut self) {
        self.open = true;
        self.page = Page::Measure;
    }

    pub(super) fn bind_atlas(&mut self, store: AtlasStore) {
        self.store = store;
        self.discovery.reload_ratings();
        self.measured = None;
        self.pending = None;
        self.atlas = None;
        self.error = None;
        self.cache = MapCache::default();
    }

    fn open_run(&mut self, run: sweep::MeasuredRun) {
        // Discard the receiver of any read begun before this run completed.
        self.pending = None;
        self.atlas = None;
        self.cache = MapCache::default();
        self.measured = Some(run);
        self.page = Page::Map;
        self.load();
    }

    fn load(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.error = None;
        let store = self.store.clone();
        match std::thread::Builder::new()
            .name("sound-atlas".into())
            .spawn(move || {
                let _ = tx.send(store.read(None));
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Ok(Ok(atlas)) => {
                self.cache = MapCache::default();
                self.discovery.invalidate();
                self.atlas = Some(atlas);
            }
            Ok(Err(e)) => {
                tracing::warn!("Could not read the saved takes. {e}");
                self.error = Some(e);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Reading the saved takes stopped. Press Reload atlas.".into())
            }
            Err(mpsc::TryRecvError::Empty) => return,
        }
        self.pending = None;
    }

    // Only voiced, continuous controls. Preserve the mixer, calibration, wiring,
    // discrete selectors and hidden bytes of the musician's current edit.
    fn previewed(&self, live: &HardwarePatch) -> HardwarePatch {
        let mut sem = SemanticPatch::from_hardware(live);
        for (i, p) in sem.panels.iter_mut().enumerate() {
            if !self.active[i] || self.idea_source.is_some_and(|m| m[i] == Envelope::Keep) {
                continue;
            }
            let envelope = self.idea_source.map(|modes| modes[i]);
            if let Some((_, other)) = &self.source
                && envelope != Some(Envelope::Keep)
            {
                let m = p.mix(&other.panels[self.from_unit.unwrap_or(i)], self.blend);
                p.cutoff = m.cutoff;
                if self.idea_source.is_none() {
                    p.peak = m.peak;
                    p.reso_intensity = m.reso_intensity;
                }
                p.expand = m.expand;
                p.em_attack = m.em_attack;
                if envelope != Some(Envelope::AttackRelease) {
                    p.em_decay = m.em_decay;
                    p.em_sustain = m.em_sustain;
                }
                p.em_release = m.em_release;
            }
            p.cutoff = (p.cutoff + self.cutoff).clamp(0., 1.);
            p.fine_cents = (p.fine_cents + (i as f32 - 1.) * self.width).clamp(-100., 100.);
            p.em_attack = (p.em_attack + self.rise).clamp(0., 1.);
        }
        let mut out = live.clone();
        let encoded = sem.to_hardware(Default::default());
        for (i, row) in out.panels.iter_mut().enumerate() {
            if !self.active[i] || self.idea_source.is_some_and(|m| m[i] == Envelope::Keep) {
                continue;
            }
            for (cc, _) in PANEL_EDITS {
                // Preserve untouched bytes directly, even for noncanonical pot values.
                let envelope = self.idea_source.map(|modes| modes[i]);
                let from_source = self.source.is_some() && self.blend > 0. && envelope != Some(Envelope::Keep);
                let edit = match cc {
                    pn::SG_FINE => i != 1 && self.width != 0.,
                    pn::DLPF_PEAK | pn::RESO_INT => from_source && self.idea_source.is_none(),
                    pn::EM_DECAY | pn::EM_SUSTAIN => from_source && envelope != Some(Envelope::AttackRelease),
                    pn::DLPF_CUTOFF => from_source || self.cutoff != 0.,
                    pn::EM_ATTACK => from_source || self.rise != 0.,
                    _ => from_source,
                };
                if edit {
                    row[usize::from(cc)] = encoded.panels[i][usize::from(cc)];
                }
            }
        }
        out
    }

    fn clear(&mut self) {
        self.remix = None;
        self.destination = None;
        self.reviewed = None;
        self.idea_source = None;
        self.source = None;
        self.from_unit = None;
        self.cutoff = 0.;
        self.width = 0.;
        self.rise = 0.;
        self.blend = 1.;
    }

    fn panels(&mut self, ui: &mut Ui, live: &HardwarePatch, target: Destination) -> Option<HardwarePatch> {
        ui.horizontal(|ui| {
            ui.label(if self.from_unit.is_some() {
                "TO"
            } else {
                "EDIT"
            });
            for (i, active) in self.active.iter_mut().enumerate() {
                if self.idea_source.is_some_and(|m| m[i] == Envelope::Keep) {
                    ui.colored_label(PANEL_COLORS[i], format!("{} live", UNITS[i]))
                        .on_hover_text("This panel stays unchanged, including detune. Reset the preview to edit it.");
                } else {
                    ui.toggle_value(active, UNITS[i])
                        .on_hover_text("Only selected panels change");
                }
            }
            if ui.button("Reset preview").clicked() {
                self.clear();
            }
        });
        ui.horizontal(|ui| {
            if ui.button(RichText::new("Sound idea").color(VFD_CYAN)).clicked() {
                self.page = Page::Idea;
            }
            if self.remix.is_some() && self.reviewed.is_some()
                && ui.button(RichText::new("Remix reply").color(AGENT_AMBER))
                    .on_hover_text("Reopen the same reply with your choices. Resets preview dials. Staged corners stay as they are.")
                    .clicked()
                {
                self.remix_reply();
            }
            if ui.button(RichText::new("Discover").color(KORG_ORANGE)).clicked() {
                self.page = Page::Discover;
                self.load();
            }
        });
        ui.horizontal(|ui| {
            for (i, slot) in ["A", "B"].iter().enumerate() {
                if ui.button(format!("Capture {slot}")).clicked() {
                    self.favorites[i] = Some(SemanticPatch::from_hardware(live));
                }
                if ui
                    .add_enabled(
                        self.favorites[i].is_some(),
                        egui::Button::new(format!("Use {slot}")),
                    )
                    .clicked()
                {
                    self.clear();
                    self.source = self.favorites[i].map(|s| (format!("Memory {slot}"), s));
                }
            }
        });
        if let Some((name, _)) = &self.source {
            let unit = self.from_unit.map_or("MATCHING UNITS", |i| UNITS[i]);
            ui.colored_label(VFD_CYAN, format!("FROM {unit}    {name}"));
            let mixer = SemanticPatch::from_hardware(live).mixer;
            for (i, label) in UNITS.iter().enumerate() {
                if self.active[i] && (!mixer.channel_on(i) || mixer.channel_volume(i) == 0.) {
                    ui.colored_label(
                        WARN_ORANGE,
                        format!("{label} is muted. Mixer settings will stay unchanged."),
                    );
                }
            }
        }
        egui::Frame::new()
            .fill(panel_pen::PANEL)
            .inner_margin(6.)
            .stroke(Stroke::new(1., SILK_DIM))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    dial(ui, "CUTOFF", &mut self.cutoff, 0.35, true, 64);
                    dial(ui, "ATTACK", &mut self.rise, 0.35, true, 64);
                    dial(ui, "DETUNE", &mut self.width, 12., false, 0);
                    ui.add_enabled_ui(self.source.is_some(), |ui| {
                        dial(ui, "BLEND", &mut self.blend, 1., false, 127)
                    });
                });
            });
        let preview = self.previewed(live);
        let count = preview.diff(live).count();
        ui.separator();
        ui.colored_label(VFD_CYAN, format!("PREVIEW     {count} control changes"));
        if count > 0 {
            panel_changes(ui, &preview, live);
        }
        if count == 0 {
            self.destination = None;
        } else if *self.destination.get_or_insert(target) != target {
            ui.colored_label(WARN_ORANGE, "MIDI destination changed. Check the preview again.");
            ui.label(format!("New action   /   {}", target.label));
            // A release over the old Apply or stage position cannot acknowledge.
            ui.push_id(("review-destination", target.route, target.label), |ui| {
                if ui.button("Review here").clicked() {
                    self.destination = Some(target);
                }
            });
            return None;
        }
        if count == 0 {
            ui.label("Turn a dial or choose Sound idea to preview a change.");
        } else {
            ui.label("One undo step. Leaves program memory untouched.");
        }
        let mut stage = false;
        ui.horizontal(|ui| {
            ui.label("Stage in empty XY corner");
            for (i, label) in ["A", "B", "C", "D"].iter().enumerate() {
                if ui
                    .add_enabled(count > 0, egui::Button::new(*label))
                    .clicked()
                {
                    self.corner = Some(i);
                    stage = true;
                }
            }
        });
        if stage {
            return Some(preview);
        }
        ui.add_enabled(
            count > 0,
            egui::Button::new(
                RichText::new(target.label)
                    .strong()
                    .color(KORG_ORANGE),
            ),
        )
        .clicked()
        .then_some(preview)
    }

    fn profile_view(&mut self, ui: &mut Ui, route: u64, status: &EngineStatus) {
        let Some(c) = status.capabilities.as_ref() else {
            ui.label("Waiting for instrument identity.");
            return;
        };
        ui.label(format!("MIDI inquiry · {}", c.identity));
        if c.is_ps3300 {
            ui.collapsing("Check individual PSU-3301 versions", |ui| {
                ui.label("MIDI inquiry does not identify each unit’s version. This view only explains the front-panel check.");
                ui.label("At a later startup, after saving your work and ending all sessions, hold WRITE alone while powering on.");
                ui.label("Watch each unit in turn. LED 4 is LEFT, 5 CENTER and 6 RIGHT. Read the version LED for each.");
                ui.monospace("9 = 1.00    10 to 14 = 1.01 or later");
                ui.label("Korg PSU-3301 v1.01 guide · pages 1 and 2");
            });
        }
        ui.label("Calibration history groups instruments of the same model.");
        if ui
            .add_enabled(
                self.profile.is_none(),
                egui::Button::new("Read tuning history"),
            )
            .clicked()
        {
            let key = ps3300_core::profile::unit_key(&c.manufacturer, c.family, c.member);
            let (tx, rx) = mpsc::channel();
            let profiles = self.profiles.clone();
            let result = std::thread::Builder::new()
                .name("tuning-history".into())
                .spawn(move || {
                    let result = profiles
                        .ok_or_else(|| "No profile directory.".to_string())
                        .and_then(|store| {
                            ps3300_core::drift::DriftLog::new(store.dir(), &key).read()
                        })
                        .map(|(read, skipped)| (ps3300_core::drift::report(&read), skipped));
                    let _ = tx.send(result);
                });
            match result {
                Ok(_) => self.profile = Some((route, rx)),
                Err(e) => self.drift = Some((route, Err(e.to_string()))),
            }
        }
        if let Some((source, rx)) = &self.profile {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return;
                }
                Err(_) => Err("Reading the tuning history stopped. Press Read tuning history again.".into()),
            };
            if let Err(e) = &result {
                tracing::warn!("Could not read the tuning history. {e}");
            }
            self.drift = Some((*source, result));
            self.profile = None;
        }
        let Some((source, result)) = &self.drift else {
            return;
        };
        if *source != route {
            return;
        }
        match result {
            Err(e) => {
                home_short::label(ui, Some(WARN_ORANGE), e);
            }
            Ok((report, skipped)) => {
                ui.label(format!(
                    "{} readings   /   {} skipped",
                    report.entries, skipped
                ));
                for (name, panel) in UNITS.iter().zip(&report.panels) {
                    if let Some(t) = panel {
                        let slope = t.cents_per_hour_since_power_on.map_or_else(
                            || "warm-up unknown".into(),
                            |x| format!("{x:+.2} ct/h since power-on"),
                        );
                        ui.monospace(format!("{name:6}  {:+.2} ct   {slope}", t.last_cents));
                    }
                }
            }
        }
    }

    fn empty_map(&mut self, ui: &mut Ui) {
        ui.strong("No measured sounds to show yet");
        ui.label("The map places each take by brightness and attack time. Review the settings without playing a note.");
        if ui.add_sized([176., 28.], egui::Button::new("Review measurement")).clicked() {
            self.open_measure();
        }
    }

    fn map(&mut self, ui: &mut Ui) {
        self.poll();
        let empty = self.measured.is_none() && self.atlas.as_ref().is_some_and(|a| a.entries.is_empty() && a.unreadable_lines == 0)
            && !self.layers.any();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.pending.is_none(), egui::Button::new("Reload atlas"))
                .clicked()
            {
                self.load();
            }
            if self.pending.is_some() {
                ui.spinner();
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            if empty {
                return;
            }
            if self.measured.is_some() {
                if ui.button("Browse atlas").clicked() {
                    self.measured = None;
                    self.cache = MapCache::default();
                }
            } else {
                let region = ui.label("Region");
                ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(112.))
                    .labelled_by(region.id);
            }
            if ui.checkbox(&mut self.fit, "Fit takes").changed() {
                self.cache.key = None;
            }
        });
        if let Some(error) = &self.error {
            home_short::label(ui, Some(WARN_ORANGE), error);
            return;
        }
        let Some(atlas) = &self.atlas else { return };
        if empty {
            if self.pending.is_none() {
                self.empty_map(ui);
            }
            return;
        }
        if atlas.unreadable_lines > 0 {
            ui.colored_label(
                WARN_ORANGE,
                format!("{} unreadable entries skipped", atlas.unreadable_lines),
            );
        }
        let incompatible = atlas.incompatible_brightness();
        if incompatible > 0 {
            ui.label(format!(
                "Remeasure {incompatible} saved takes to include them on this brightness map. Your patches are still saved."
            ));
        }
        let run = self.measured.as_ref();
        let query = if let Some(r) = run {
            ui.colored_label(VFD_CYAN, format!("THIS RUN   /   {}   /   KEY {}", r.region, r.key));
            self.target.key = Some(r.key);
            String::new()
        } else {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.same_key, "Match key");
                let key = ui.label("MIDI key");
                if ui.add(egui::DragValue::new(&mut self.key).range(0..=127))
                    .labelled_by(key.id).changed()
                {
                    self.same_key = true;
                }
                self.target.key = self.same_key.then_some(self.key);
                ui.label("Click to find nearby takes.");
            });
            self.filter.trim().to_lowercase()
        };
        let entries = atlas.entries.iter().filter(|e| {
            if let Some(r) = run {
                return r.matches(e);
            }
            e.explored
                .as_ref()
                .is_some_and(|x| query.is_empty() || x.region.to_lowercase().contains(&query))
        });
        // Keep the axes stable as the target moves. Fit the entire filtered set
        // when it changes, including takes outside the nearest 1,000.
        if self
            .cache
            .key
            .as_ref()
            .is_none_or(|(old, q)| old.key != self.target.key || *q != query)
        {
            self.plot = if self.fit {
                Plot::fit(entries.clone().filter_map(|entry| {
                    let x = entry.explored.as_ref()?;
                    self.target.distance(x.key, &x.descriptors)?;
                    Some((x.descriptors.centroid_hz?, x.descriptors.attack_ms?))
                }))
            } else {
                Plot::default()
            };
            let recenter = |v: f32, axis: [f32; 2]| {
                if (axis[0]..=axis[1]).contains(&v) {
                    v
                } else {
                    Plot::read(axis, 0.5)
                }
            };
            self.target.centroid_hz =
                Some(recenter(self.target.centroid_hz.unwrap(), self.plot.hz));
            self.target.attack_ms =
                Some(recenter(self.target.attack_ms.unwrap() + 10., self.plot.time) - 10.);
        }
        let plot = self.plot;
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 144.),
            Sense::click_and_drag(),
        );
        let inner = rect.shrink(10.);
        let paint = ui.painter();
        paint.rect_filled(rect, 3., VFD_BG);
        for i in 1..4 {
            let f = i as f32 / 4.;
            paint.vline(
                inner.left() + f * inner.width(),
                inner.y_range(),
                Stroke::new(1., SILK_DIM.gamma_multiply(0.28)),
            );
            paint.hline(
                inner.x_range(),
                inner.top() + f * inner.height(),
                Stroke::new(1., SILK_DIM.gamma_multiply(0.28)),
            );
        }
        let pos = |hz: f32, ms: f32| {
            Pos2::new(
                inner.left() + Plot::fraction(plot.hz, hz) * inner.width(),
                inner.bottom() - Plot::fraction(plot.time, ms + 10.) * inner.height(),
            )
        };
        if (response.clicked() || response.dragged())
            && let Some(p) = response.interact_pointer_pos()
        {
            self.target.centroid_hz =
                Some(Plot::read(plot.hz, (p.x - inner.left()) / inner.width()));
            self.target.attack_ms =
                Some(Plot::read(plot.time, (inner.bottom() - p.y) / inner.height()) - 10.);
        }
        if self
            .cache
            .key
            .as_ref()
            .is_none_or(|(target, q)| *target != self.target || *q != query)
        {
            let (nearest, total) = self.target.rank(entries, 1000);
            self.cache = MapCache {
                key: Some((self.target, query)),
                octave: None,
                total,
                // A reviewed run has at most twelve points. Copy only visible results.
                points: nearest
                    .iter()
                    .filter_map(|(e, _)| {
                        let d = &e.explored.as_ref()?.descriptors;
                        Some((d.centroid_hz?, d.attack_ms?))
                    })
                    .collect(),
                nearest: nearest
                    .into_iter()
                    .take(run.map_or(4, |r| r.count()))
                    .map(|(e, _)| e.clone())
                    .collect(),
            };
        }
        let total = self.cache.total;
        for &(hz, ms) in &self.cache.points {
            paint.circle_filled(pos(hz, ms), 2.5, VFD_CYAN);
        }
        let (hz, ms) = (
            self.target.centroid_hz.unwrap(),
            self.target.attack_ms.unwrap(),
        );
        paint.circle_stroke(pos(hz, ms), 7., Stroke::new(2., KORG_ORANGE));
        ui.monospace(format!(
            "BRIGHTER →   {hz:.0} Hz      SLOWER ↑   {ms:.0} ms"
        ));
        if let Some(r) = run {
            if total != r.count() {
                ui.colored_label(WARN_ORANGE, format!("{total} of {} saved takes available. Reload atlas to retry.", r.count()));
            } else {
                ui.label(format!("{total} saved takes. Closest first."));
                if total > 1 {
                    ui.label("Hover for measured changes from take 1 when available.");
                }
            }
        } else if total == 0 {
            if self.same_key || !self.filter.trim().is_empty() {
                ui.label("No takes match the selected filters.");
                if ui.button("Clear filters").clicked() {
                    self.filter.clear();
                    self.same_key = false;
                    self.target.key = None;
                    self.cache.key = None;
                }
            } else {
                self.empty_map(ui);
                return;
            }
        } else {
            ui.label(format!(
                "{total} matching takes. Up to 1,000 closest shown."
            ));
        }
        if self.layers.controls(ui, &self.cache.nearest) {
            self.review_layers();
            return;
        }
        if self.layers.building && self.layers.any()
            && ui.button("Open Sound idea").on_hover_text("Combine saved takes with a sketch and an assistant's reply. Measurements stay private unless you include them.").clicked()
        {
            self.page = Page::Idea;
            return;
        }
        let first = run.and_then(|r| {
            self.cache.nearest.iter()
                .find(|e| e.explored.as_ref().is_some_and(|x| x.take == 1))
                .map(|entry| (r, entry))
        });
        if run.is_some() && first.is_none() && total > 0 {
            ui.label("Take 1 unavailable. Showing absolute measurements only.");
        }
        for e in &self.cache.nearest {
            let x = e.explored.as_ref().unwrap();
            let d = &x.descriptors;
            let label = format!(
                "{}  ·  {}  ·  key {}  ·  {:.0} Hz  /  {:.0} ms",
                x.region,
                x.take,
                x.key,
                d.centroid_hz.unwrap(),
                d.attack_ms.unwrap()
            );
            if ui
                .add_enabled(self.layers.accepts(e), egui::Button::new(&label))
                .on_disabled_hover_text("Select a destination and a take with moves on just one panel.")
                .on_hover_ui(|ui| {
                    ui.strong(&e.patch_name);
                    ui.label(format!("{} · {} ms hold", e.id, x.hold_ms));
                    ui.colored_label(VFD_CYAN, "RECORDED");
                    if let Some((run, reference)) = first
                        && let Some((hz, ms)) = run.change(reference, e)
                    {
                        ui.label(format!("vs take 1   Centroid {hz:+.1} Hz   Attack {ms:+.1} ms"));
                    }
                    if let Some(minutes) = e.minutes_since_power_on {
                        ui.label(format!("Power on   {minutes:.1} min"));
                    }
                    if let Some(hz) = d.measured_hz {
                        ui.label(format!("Pitch {hz:.1} Hz"));
                    }
                    if let Some(db) = d.level_dbfs {
                        ui.label(format!("Level {db:.1} dBFS"));
                    }
                    if let Some(ms) = d.release_ms {
                        ui.label(format!("Release {ms:.0} ms"));
                    }
                    let octave = &mut self.cache.octave;
                    if octave.as_ref().is_none_or(|(id, _)| *id != e.id) {
                        *octave = Some((e.id.clone(), octave_rows(e, &atlas.entries)));
                    }
                    if let Some((_, rows)) = octave
                        && !rows.is_empty()
                    {
                        ui.separator();
                        ui.colored_label(VFD_CYAN, "SAME SAVED KNOBS   /   OTHER OCTAVE");
                        for row in rows {
                            ui.label(row.as_str());
                        }
                    }
                    if let Some(i) = source_unit(x) {
                        // Reuse the saved key-specific reading and its provenance.
                        let p = &e.panels[i];
                        ui.separator();
                        ui.colored_label(PANEL_COLORS[i], format!("{}   /   KNOB ESTIMATES", UNITS[i]));
                        for (field, label, value, unit) in [
                            ("cutoff_hz", "Cutoff", p.physical.cutoff_hz, "Hz"),
                            ("em_attack_ms", "Attack", p.physical.em_attack_ms, "ms"),
                            ("em_release_ms", "Release", p.physical.em_release_ms, "ms"),
                        ] {
                            if let Some(v) = value {
                                let suffix = if p.extrapolated.iter().any(|s| s == field) {
                                    " (extrapolated)"
                                } else {
                                    ""
                                };
                                ui.label(format!("{label} {v:.0} {unit}{suffix}"));
                            }
                        }
                    }
                    if let Some(s) = ps3300_core::atlas::warm_up_warning(e.minutes_since_power_on) {
                        ui.colored_label(WARN_ORANGE, s);
                    }
                })
                .clicked()
            {
                if self.layers.building {
                    self.layers.put(e);
                    return;
                }
                self.reviewed = None;
                self.idea_source = None;
                self.from_unit = source_unit(x);
                if let Some(source) = self.from_unit {
                    self.active = std::array::from_fn(|i| i == source);
                }
                self.source = Some((label, e.knobs));
                self.blend = 1.;
                self.width = 0.;
                self.rise = 0.;
                self.cutoff = 0.;
                self.page = Page::Panels;
            }
        }
    }
}

fn save_local(
    ui: &Ui,
    library: &PresetLibrary,
    file: PresetFile,
) -> Result<Receiver<Result<String, String>>, String> {
    let library = PresetLibrary::new(library.dir.to_path_buf());
    let ctx = ui.ctx().clone();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("lab-save".into())
        .spawn(move || {
            let _ = tx.send(library.save_copy(file).map_err(|e| e.to_string()));
            ctx.request_repaint();
        })
        .map_err(|e| format!("Could not start preset save. {e}"))?;
    Ok(rx)
}

impl Ps3300App {
    pub(in crate::app) fn poll_lab_save(&mut self) {
        let Some(rx) = &self.lab.saving else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("The preset writer stopped.".into()),
        };
        self.lab.saving = None;
        match result {
            Ok(name) => {
                self.presets = picker_rows(&self.library);
                self.notify(format!("Saved local preset · {name}"));
            }
            Err(e) => {
                tracing::warn!("Could not save local preset. {e}");
                self.refuse(format!("Could not save local preset. {}", home_short::in_words(&e)));
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn test_lab_atlas(&mut self, atlas: AtlasRead) {
        self.lab.open = true;
        self.lab.atlas = Some(atlas);
    }

    pub(super) fn open_idea_editor(&mut self) {
        if self.lab.sweep.playing() || self.lab.pin_pad.is_some() || self.lab.reviewed.is_some()
            || self.lab.sketch.review_pending()
        {
            self.lab.open = true;
            self.notify("Finish the current Sound Lab review or run first.");
            return;
        }
        self.lab.page = Page::Idea;
        self.lab.open = true;
        self.lab.focus_phrase = true;
    }

    pub(super) fn sound_lab(&mut self, ctx: &egui::Context, docked: bool) {
        let mut open = self.lab.open;
        let route = self.engine.route_generation();
        let panics = self.engine.panic_count();
        // Every page works on the player's own sound, also while a run or a held pulse moves what sounds.
        let live = self.engine.read(|s| s.stopped_patch());
        if self.lab.reviewed.as_ref().is_some_and(|r| !r.current(&self.engine, &live)) {
            self.lab.clear();
            self.lab.active = [true, false, true];
            self.notify("Assistant preview cleared. The instrument changed or the invitation expired.");
        }
        let mut apply = None;
        let mut pin_action = None;
        if !docked {
        egui::Window::new("Sound Lab")
            .order(VIEW_ORDER)
            .open(&mut open)
            .pivot(Align2::RIGHT_BOTTOM)
            .default_pos(ctx.content_rect().right_bottom() - Vec2::splat(16.))
            .default_width(430.)
            .default_height(585.)
            .min_width(395.)
            .max_height(ctx.content_rect().height() - 110.)
            .vscroll(true)
            .show(ctx, |ui| {
                let measuring = self.lab.sweep.playing() || self.lab.tracker.active();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    if measuring {
                        ui.disable();
                    }
                    let find = egui::Button::new(RichText::new("Find").color(KORG_ORANGE));
                    if matches!(self.lab.page, Page::PinPad(_)) {
                        ui.add_enabled(false, find).on_disabled_hover_text("Leave the XY layout before opening Find.");
                    } else if ui.add(find).clicked() {
                        self.open_find();
                    }
                    ui.selectable_value(&mut self.lab.page, Page::Panels, "Panels");
                    if ui
                        .selectable_value(&mut self.lab.page, Page::Map, "Sound map")
                        .clicked()
                        && self.lab.atlas.is_none()
                    {
                        self.lab.load();
                    }
                    ui.selectable_value(&mut self.lab.page, Page::Measure, "Measure");
                    ui.selectable_value(&mut self.lab.page, Page::Monitor, "Monitor");
                    if !measuring && ui.button(RichText::new("PANIC").color(LED_RED)).clicked() {
                        self.panic();
                    }
                });
                ui.separator();
                if measuring {
                    ui.horizontal(|ui| {
                        ui.strong(if self.lab.tracker.active() {
                            "Checking tuning"
                        } else {
                            "Measuring cutoff and attack"
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let stop = egui::Button::new(RichText::new("Stop and PANIC").strong());
                            if ui.add_sized([130., 30.], stop).on_hover_text(STOP_TIP).clicked() {
                                self.panic();
                            }
                        });
                    });
                    ui.label("Closing Sound Lab also sends PANIC and stops all notes.");
                }
                if self.lab.sweep.playing() {
                    self.lab.page = Page::Measure;
                }
                if self.lab.tracker.active() {
                    self.drift_page(ui);
                    return;
                }
                match self.lab.page {
                    Page::PinPad(origin) => {
                        let pad = self.lab.pin_pad.get_or_insert_with(|| idea::xy::Pad::new(&self.lab.sketch, &self.engine));
                        pin_action = pad.show(ui, &self.engine, origin);
                    }
                    Page::Find => self.find_page(ui),
                    Page::Idea => self.lab.ideas(ui, &live, self.guard_server.as_ref(), &self.engine),
                    Page::Instrument => {
                        self.lab.instrument.show(ui,&self.lab.store);
                        if self.lab.instrument.tracking() { self.drift_page(ui); }
                    }
                    Page::Measure => self.show_measure(ui),
                    Page::Panels => apply = self.lab.panels(ui, &live, Destination::read(&self.engine)),
                    Page::Map => self.lab.map(ui),
                    Page::Discover | Page::Teach => {
                        let input = self.hub.input(ps3300_audio::Role::Synth);
                        self.lab.discovery.observe(ui, &self.engine, &live, input.as_ref());
                        if let Some(t) = self.engine.status().trajectory {
                            ui.colored_label(VFD_CYAN, RichText::new(t.name).strong());
                            if self.lab.page == Page::Teach {
                                self.lab.lesson.progress(ui, &live, t.started_ms, t.progress);
                            }
                            ui.add(egui::ProgressBar::new(t.progress).show_percentage());
                            ui.label("The movement is playing. PANIC stops immediately and can leave the last values.");
                            self.lab.monitor.show_input(ui, input.as_ref());
                            ui.ctx().request_repaint_after(Duration::from_millis(50));
                        } else if self.lab.page == Page::Teach {
                            self.teach_dial(ui, &live);
                        } else if let Some(preset) = self.lab.discover(ui, &live) {
                            match save_local(ui, &self.library, preset) {
                                Ok(rx) => self.lab.saving = Some(rx),
                                Err(e) => self.lab.discovery.message = e,
                            }
                        }
                        if let Some(preset) = self.lab.discovery.play.take() {
                            self.lab.discovery.message = self.perform_motion(&live, preset).unwrap_or_else(|e| e);
                        }
                    }
                    Page::Monitor => {
                        if let Some((tool, owner, stopping)) = self
                            .guard_server
                            .as_ref()
                            .and_then(|s| s.active_job_summary())
                        {
                            let state = if stopping { "Stopping" } else { "Running" };
                            ui.label(format!("{state}   {tool}   /   {owner}"));
                        }
                        let worker = self.engine.worker_status();
                        let stats = self.engine.tick_lateness();
                        let status = self.engine.status();
                        // Share the toolbar's worker and MIDI mode warnings.
                        let (color, _, link) = link_light(&status.connection, status.mode_detected, &worker, 0.);
                        ui.colored_label(color, format!("{link}   •   route {route}"));
                        if let Some(servo) = self.engine.servo_status() {
                            let (line, tip) = stage::beat_line(&servo, now_ms());
                            ui.colored_label(VFD_CYAN, line).on_hover_text(tip);
                        }
                        let input = self.hub.input(ps3300_audio::Role::Synth);
                        self.lab.monitor.show(ui, route, &stats, input.as_ref());
                        ui.separator();
                        ui.colored_label(VFD_CYAN, "MIDI   /   SINCE LAUNCH");
                        ui.monospace(format!(
                            "Max tick delay  {:.2} ms    Skipped  {}",
                            stats.worst_tick_ms, stats.ticks_skipped
                        ));
                        ui.monospace(format!(
                            "Max event delay  {:.2} ms    Starts blocked  {}",
                            stats.worst_deadline_ms,
                            self.engine.rejected_starts()
                        )).on_hover_text("Longest delay waking for a deadline between ticks. This measures the MIDI worker, before any hardware or audio latency.");
                        ui.label(format!(
                            "{} messages sent   /   {} PANIC requests",
                            status.messages_sent,
                            self.engine.panic_count()
                        ));
                        ui.separator();
                        ui.colored_label(VFD_CYAN, "TUNING   /   MODEL HISTORY");
                        self.lab.profile_view(ui, route, &status);
                        ui.separator();
                        ui.colored_label(VFD_CYAN, "PROGRAM MEMORY   /   THIS SESSION");
                        let records = self.engine.recent_writes();
                        if records.is_empty() {
                            ui.label("No completed write attempts.");
                        }
                        for (i, r) in records.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                ui.collapsing(
                                    format!(
                                        "{}    {}    •    {}    {} ms",
                                        r.slot, r.patch, r.outcome, r.duration_ms
                                    ),
                                    |ui| {
                                        home_short::label(ui, None, &format!("Route {}   {}", r.route, r.message));
                                        if let Some(path) = &r.backup {
                                            let path = path.display().to_string();
                                            ui.monospace(home_short::shown(&path)).on_hover_text(path);
                                        }
                                    },
                                );
                            });
                        }
                    }
                }
            });
        }
        if !open {
            self.stop_lab_on_close();
        }
        self.lab.finder.rest_unless_shown(open && self.lab.page == Page::Find);
        if !open || self.lab.page != Page::Teach {
            self.lab.lesson = Default::default();
        }
        // Source choices are only valid on a direct return. Visiting the map
        // could replace a selected layer while leaving its panel index intact.
        if !open || self.lab.page != Page::Panels {
            self.lab.remix = None;
        }
        if !open || self.lab.page != Page::Idea {
            self.lab.focus_phrase = false;
            self.lab.sketch.withdraw();
        }
        self.lab.open = open;
        if let Some(action) = pin_action && open && matches!(self.lab.page, Page::PinPad(_)) {
            if let idea::xy::Action::Leave(destination) = action {
                self.lab.page = destination.page();
            } else if let Some(pad) = &mut self.lab.pin_pad {
                if self.engine.program_change_pending().is_some() && matches!(action, idea::xy::Action::Stage) {
                    self.refuse("Finish the program change before staging pins.");
                } else {
                    self.engine.write(|state| pad.commit(state, &self.engine, action));
                }
            }
        }
        if !open && let Page::PinPad(origin) = self.lab.page {
            self.lab.page = origin.page();
        }
        if !matches!(self.lab.page, Page::PinPad(_)) {
            self.lab.pin_pad = None;
        }
        if let Some(patch) = apply {
            let corner = self.lab.corner.take();
            if !open || self.lab.destination != Some(Destination::read(&self.engine))
                || self.engine.program_change_pending().is_some()
            {
                self.refuse("Destination or program changing. Review the preview again.");
                return;
            }
            if let Some(i) = corner {
                let staged = self.engine.write(|s| {
                    let now = s.stopped_patch();
                    if self.lab.reviewed.as_ref().is_some_and(|r| !r.matches_panel(&self.engine, &now))
                        || now != live
                        || self.engine.route_generation() != route
                        || self.engine.panic_count() != panics
                        || s.corner_patches[i].is_some()
                    {
                        return false;
                    }
                    let mut added = [None, None, None, None];
                    added[i] = Some(patch);
                    s.stage_corners(s.corner_generation(), added).is_some()
                });
                if staged {
                    self.notify(format!(
                        "Staged in XY corner {}. Open XY Morph to perform.",
                        ["A", "B", "C", "D"][i]
                    ));
                } else {
                    self.refuse("Corner occupied, preview unsafe or panel changed. Review the preview and choose an empty corner.");
                }
                return;
            }
            if self.comparing()
                || self.slot_write.is_some()
                || self.engine.program_change_pending().is_some()
            {
                self.refuse("Finish A/B, the program change or WRITE before applying a variation.");
                return;
            }
            self.touch("Sound Lab");
            let result = self.engine.write(|s| {
                let now = s.stopped_patch();
                if self.engine.route_generation() != route || self.engine.panic_count() != panics || now != live
                    || self.lab.reviewed.as_ref().is_some_and(|r| !r.matches_panel(&self.engine, &now))
                {
                    return Err("The instrument changed. Review the new preview.");
                }
                let mut checked = patch.clone();
                if !s.limiter.enforce(&mut checked).is_empty() || checked != patch {
                    return Err(
                        "The safety limiter would change the preview. Reduce resonance first.",
                    );
                }
                // The dials alone. The whole preview would also put back a FINE that a held pulse trims.
                let moved: Vec<_> = patch.diff(&live).collect();
                for &(target, cc, _) in &moved {
                    s.hands.touched(target, cc, Instant::now());
                }
                Ok(s.edit("Sound Lab", |hw| moved.iter().for_each(|&(target, cc, v)| hw.set(target, cc, v))))
            });
            match result {
                Ok(edit) => {
                    self.lab.clear();
                    self.notify(format!(
                        "Sound Lab applied {} controls. Undo returns to the previous sound.",
                        edit.changed_ccs
                    ));
                }
                Err(why) => self.refuse(why),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use ps3300_midi::EngineConfig;

    // Hold the real window in its waiting state without starting a measurement.
    pub(super) fn check_active_window<T>(page: Page, begin: impl Fn(&mut Lab, Receiver<T>)) {
        let warning = "Closing Sound Lab also sends PANIC and stops all notes.";
        for [width, height] in [MIN_WINDOW, DEFAULT_WINDOW] {
            for (theme, action) in [(egui::Theme::Dark, "Close window"), (egui::Theme::Light, "Stop and PANIC")] {
                let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
                let dir = ps3300_core::test_dir::fresh("lab");
                let mut h = Harness::builder()
                    .with_size((width, height))
                    .build_eframe(|cc| Ps3300App::new(None, cc, engine.clone(), PresetLibrary::new(dir), 3300, true));
                h.input_mut().system_theme = Some(theme);
                let (tx, rx) = mpsc::channel();
                let lab = &mut h.state_mut().lab;
                lab.open = true;
                lab.page = page;
                begin(lab, rx);
                h.run_steps(8);
                for label in ["Find", "Panels", "Sound map", "Measure", "Monitor"] {
                    assert!(h.get_by_label(label).accesskit_node().is_disabled(), "{label}");
                }
                let bounds = h.get_by_label("Sound Lab").rect();
                let stop = h.get_by_label("Stop and PANIC");
                assert!(bounds.contains_rect(h.get_by_label(warning).rect()));
                assert!(bounds.contains_rect(stop.rect()));
                assert!(!stop.accesskit_node().is_disabled());
                let before = engine.panic_count();
                h.get_by_label(action).click();
                h.run_steps(4);
                assert!(engine.panic_count() > before);
                assert_eq!(h.state().lab.open, action == "Stop and PANIC");
                drop(tx);
                h.run_steps(4);
                if h.state().lab.open {
                    assert!(h.query_by_label(warning).is_none());
                    assert!(!h.get_by_label("Monitor").accesskit_node().is_disabled());
                }
                engine.shutdown();
            }
        }
    }

    #[test]
    fn octave_comparison_requires_matching_knobs_duration_and_a_valid_take() {
        use ps3300_core::atlas::{Descriptors, Explored};
        let point = Explored {
            region: "Test".into(),
            run_started_unix_ms: 1,
            take: 1,
            key: 60,
            hold_ms: 900,
            moved: [("panel_1.cutoff".to_owned(), 0.5)].into(),
            descriptors: Descriptors {
                verdict: "ok".into(),
                centroid_hz: Some(1500.),
                attack_ms: Some(60.),
                ..Default::default()
            },
        };
        let a = AtlasEntry::explored(point, "patch", SemanticPatch::default(), None, [None; 3], 0)
            .unwrap();
        let mut b = a.clone();
        b.explored.as_mut().unwrap().key = 72;
        assert_eq!(octave_rows(&a, &[a.clone(), b.clone()]).len(), 1);
        b.knobs.panels[0].cutoff = 0.27;
        assert!(octave_rows(&a, std::slice::from_ref(&b)).is_empty());
        b.knobs = a.knobs;
        b.explored.as_mut().unwrap().hold_ms = 1500;
        assert!(octave_rows(&a, std::slice::from_ref(&b)).is_empty());
        b.explored.as_mut().unwrap().hold_ms = 900;
        b.explored.as_mut().unwrap().descriptors.verdict = "wrong_note".into();
        assert!(octave_rows(&a, &[b]).is_empty());
    }

    #[test]
    fn fit_covers_a_cluster_and_round_trips_clicks_even_for_a_single_take() {
        let plot = Plot::fit([(1231., 10.), (2168., 180.)].into_iter());
        assert!(Plot::fraction(plot.hz, 2168.) - Plot::fraction(plot.hz, 1231.) > 0.8);
        for p in [plot, Plot::fit([(1800., 0.)].into_iter()), Plot::default()] {
            for a in [p.hz, p.time] {
                for v in [0., 0.25, 0.5, 1.] {
                    assert!((Plot::fraction(a, Plot::read(a, v)) - v).abs() < 0.0001);
                }
            }
        }
    }

    #[test]
    fn a_center_filter_can_be_previewed_on_left_without_copying_pitch_or_mixer() {
        let patch = HardwarePatch::default();
        let mut source = SemanticPatch::from_hardware(&patch);
        source.panels[1].cutoff = 0.25;
        source.panels[1].fine_cents = 75.;
        source.mixer.ch1_on = false;
        let lab = Lab {
            source: Some(("CENTER".into(), source)),
            from_unit: Some(1),
            active: [true, false, false],
            ..Lab::default()
        };
        let out = lab.previewed(&patch);
        assert_eq!(out.panels[0][pn::DLPF_CUTOFF as usize], 32);
        assert_eq!(
            out.panels[0][pn::SG_FINE as usize],
            patch.panels[0][pn::SG_FINE as usize]
        );
        assert_eq!(out.panels[1..], patch.panels[1..]);
        assert_eq!(out.mixer, patch.mixer);
    }

    #[test]
    fn idea_preserves_unrequested_controls_across_the_entire_cc_range() {
        let mut live = HardwarePatch::default();
        let mut lab = Lab {
            active: [true; 3],
            source: Some(("Idea".into(), SemanticPatch::from_hardware(&live))),
            ..Default::default()
        };
        for byte in 0..=127 {
            live.panels = [[byte; 128]; 3];
            for layer in [true, false] {
                lab.idea_source = Some([if layer { Envelope::AttackRelease } else { Envelope::Full }; 3]);
                for (_, cc, _) in lab.previewed(&live).diff(&live) {
                    assert!(matches!(cc, pn::DLPF_EXPAND | pn::DLPF_CUTOFF | pn::EM_ATTACK | pn::EM_RELEASE)
                        || (!layer && matches!(cc, pn::EM_DECAY | pn::EM_SUSTAIN)));
                }
            }
            lab.blend = 0.;
            assert_eq!(lab.previewed(&live), live);
            lab.blend = 1.;
        }
    }

    #[test]
    fn preview_is_local_and_preserves_the_center_mixer_and_hidden_bytes() {
        let mut patch = HardwarePatch::default();
        patch.panels[0][127] = 91;
        let mut lab = Lab::default();
        assert_eq!(lab.previewed(&patch), patch);
        lab.width = 7.;
        lab.cutoff = -0.15;
        let changed = lab.previewed(&patch);
        assert_ne!(changed.panels[0], patch.panels[0]);
        assert_ne!(changed.panels[2], patch.panels[2]);
        assert_eq!(changed.panels[1], patch.panels[1]);
        assert_eq!(changed.panels[0][127], 91);
        assert_eq!(changed.mixer, patch.mixer);
        assert_eq!(changed.virtual_cables, patch.virtual_cables);
        lab.clear();
        assert_eq!(lab.previewed(&patch), patch);
    }
}
