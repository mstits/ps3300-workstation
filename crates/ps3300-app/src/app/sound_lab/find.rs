//! One ordinary undoable edit at a time. Reviewing has no side effects on the engine.
mod evolution;
mod exact;
mod individual;
mod keys;
#[cfg(test)]
mod pages_tests;
mod pitch;
mod pressure;
mod response;
mod returns;
mod sieve;
use super::*;
use ps3300_audio::wav::ReferenceSpan;
use ps3300_core::{codec::cc_to_ten_bit, curves};

fn named_comparison(phrase: &str, name: &str) -> bool {
    phrase.trim().trim_end_matches(['.', '!']).trim_end().eq_ignore_ascii_case(name)
}

const DIALS: [(u8, &str); 7] = [
    (pn::DLPF_CUTOFF, "Cutoff"),
    (pn::EM_ATTACK, "Attack"),
    (pn::EM_DECAY, "Decay"),
    (pn::EM_RELEASE, "Release"),
    (pn::RESO_1, "Resonator 1"),
    (pn::RESO_2, "Resonator 2"),
    (pn::RESO_3, "Resonator 3"),
];

/// Dial index and CC limits for the first Low / High comparison.
const CUTOFF_LESSON: (usize, u8, u8) = (0, 36, 84);

fn control_name(cc: u8) -> &'static str {
    DIALS
        .iter()
        .find(|(c, _)| *c == cc)
        .map(|x| x.1)
        .unwrap_or(match cc {
            pn::DLPF_PEAK => "Peak",
            pn::DLPF_EXPAND => "Expand",
            pn::DLPF_MOD_ON => "Filter modulation",
            pn::EM_SUSTAIN => "Sustain",
            pn::RESO_INT => "Resonator amount",
            pn::MG2_FREQ => "MG2 rate",
            pn::RESO_MG2_MOD => "Resonator sweep",
            _ => "Control",
        })
}

/// Only inspect controls the reviewed edit would actually replace. The
/// worker can still advance after rendering, so apply repeats this check.
#[derive(Debug, PartialEq)]
enum EditBlock {
    Waiting,
    Fine { panel: Option<usize>, cc: u8, raw: u16 },
}

fn check_controls(
    image: &ps3300_midi::sysex::ProgramImage,
    expected: &HardwarePatch,
    next: &HardwarePatch,
) -> Result<(), EditBlock> {
    use ps3300_core::hardware::CcTarget;
    let sent = image.patch();
    for (target, cc, _) in next.diff(expected) {
        let value = expected.get(target, cc);
        if sent.get(target, cc) != value {
            return Err(EditBlock::Waiting);
        }
        if let Some(raw) = image.ten_bit(target, cc)
            && raw != cc_to_ten_bit(value)
        {
            let panel = match target {
                CcTarget::Panel(i) => Some(usize::from(i)),
                CcTarget::Mixer => None,
            };
            return Err(EditBlock::Fine { panel, cc, raw });
        }
    }
    Ok(())
}

// Automatic comparisons temporarily lower each participating panel's level.
// A keyboard trial leaves those levels alone. Dispatch still checks every frame.
fn preview_level_block(image: &ps3300_midi::sysex::ProgramImage, base: &HardwarePatch, protect: [bool; 3]) -> Option<usize> {
    use ps3300_core::{cc::mixer, hardware::CcTarget};
    (0..3).find(|&i| {
        let cc = mixer::CH_VOLUME[i];
        !protect[i] && image.ten_bit(CcTarget::Mixer, cc) != Some(cc_to_ten_bit(base.get(CcTarget::Mixer, cc)))
    })
}

fn alternate_dial(image: &ps3300_midi::sysex::ProgramImage, base: &HardwarePatch, panel: usize) -> Option<usize> {
    let target = ps3300_core::hardware::CcTarget::Panel(panel as u8);
    DIALS.iter().position(|&(cc, _)| {
        image.ten_bit(target, cc) == Some(cc_to_ten_bit(base.get(target, cc)))
    })
}

/// The words Describe offers, and what each one tries.
const QUICK_CHOICES: [(&str, &str); 9] = [
    ("Duck quack", "A sharp start and a nasal vowel"),
    ("Linger", "The note rings on after you let go of the key"),
    ("Shimmer", "The resonators move while you hold a key"),
    ("Warm", "Softer highs and a slower start"),
    ("Cascade", "The panels come in one after another"),
    ("Bloom", "A pluck that swells into a darker layer"),
    ("Choir", "Vowels that change while you hold a key"),
    ("Pressure Lock", "Compare how long each panel rings after you let go of the keys"),
    ("Vowel Sieve", "Set a different pulse on each panel of one held vowel"),
];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Direction {
    Linger,
    Quack,
    Shimmer,
    Soft,
    Relay,
    Bloom,
    Choir,
    Dial,
    Sample([u8; 4]),
}
impl Direction {
    fn parse(t: &str) -> Option<Self> {
        let lower = t.trim().to_lowercase();
        if matches!(lower.trim_end_matches(['.', '!']), "linger" | "longer release" | "let the note linger after i lift my finger") {
            return Some(Self::Linger);
        }
        let mut found = None;
        for w in lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let d = match w {
                "a" | "the" | "like" | "make" | "sound" | "me" | "it" | "an" | "please" | "i"
                | "want" | "to" | "of" | "that" | "is" | "s" | "pad" => continue,
                "duck" | "quack" | "quacking" | "quacks" => Self::Quack,
                "shimmer" | "shimmering" | "glass" | "glassy" => Self::Shimmer,
                "soft" | "warm" | "velvet" | "mellow" => Self::Soft,
                "bloom" | "blooming" | "pluck" | "plucked" | "swell" => Self::Bloom,
                "choir" | "choral" | "vowel" | "vowels" => Self::Choir,
                "relay" | "cascade" | "cascading" | "stagger" => Self::Relay,
                _ => return None,
            };
            if found.is_some_and(|x| x != d) {
                return None;
            }
            found = Some(d);
        }
        found
    }
    fn names(self) -> [&'static str; 3] {
        match self {
            Self::Linger => ["Short tail", "Gentle fade", "Long tails"],
            Self::Quack => ["Peep", "Quack", "Honk"],
            Self::Shimmer => ["Ripple", "Glint", "Flicker"],
            Self::Soft => ["Felt", "Velvet", "Haze"],
            Self::Bloom => ["Dewdrop", "Blossom", "Afterglow"],
            Self::Choir => ["Round", "Open", "Bright"],
            Self::Relay => ["Left first", "Right first", "Slow rise"],
            Self::Sample(_) => ["Darker", "Fitted", "Brighter"],
            Self::Dial => ["Low", "Middle", "High"],
        }
    }
    fn why(self) -> &'static str {
        match self {
            Self::Linger => "Release lets a note fade after you lift your finger. The attack stays the same. Longer tails can overlap the next key.",
            Self::Quack => {
                "A fast attack gives the beak its click. As the envelope falls, EXPAND closes the filter. The three resonators shape a nasal vowel. This is an approximation."
            }
            Self::Shimmer => {
                "MG2 moves the resonators while you hold a key. The bands emphasize different harmonics. MG2 can also affect pulse width."
            }
            Self::Soft => {
                "Cutoff softens the upper harmonics. Attack sets how slowly the note appears. Release is what remains after you lift your finger."
            }
            Self::Bloom => {
                "The first panel fades after a bright pluck. Hold the key as a darker layer rises. With three panels, a middle voice bridges the two. All layers start on the same key press."
            }
            Self::Choir => {
                "Three resonators emphasize the frequency bands of a vowel. Each extra panel brings another vowel in more slowly as the first fades. Try a sustained key with a harmonically rich oscillator. No microphone needed."
            }
            Self::Relay => {
                "Each panel reaches full level at a different time. Hold a key to hear the layers arrive. This changes attack times, not note timing."
            }
            Self::Sample(_) => {
                "The resonators emphasize the strongest vowel bands. Cutoff shapes the high end. This fits a steady tone, not the words, pitch or timing."
            }
            Self::Dial => {
                "Compare three positions of one physical control. Everything outside the selected control stays as set."
            }
        }
    }
}
/// One line with what each panel that is not protected plays, in the panel's color. `part` is given the
/// panel's place among them.
fn roles(ui: &mut Ui, protect: [bool; 3], part: impl Fn(usize) -> &'static str) {
    let mut line = egui::text::LayoutJob::default();
    let font = egui::TextStyle::Body.resolve(ui.style());
    for (rank, i) in (0..3).filter(|&i| !protect[i]).enumerate() {
        let gap = if rank == 0 { "" } else { "     " };
        line.append(gap, 0., egui::TextFormat::simple(font.clone(), PANEL_COLORS[i]));
        line.append(&format!("{} · {}", UNITS[i], part(rank)), 0., egui::TextFormat::simple(font.clone(), PANEL_COLORS[i]));
    }
    ui.label(line);
}
// Approximate vowel targets. Rotate the order for each variation. The
// first and last layers share the same roles with two or three panels.
fn choir_voice(pick: usize, rank: usize, count: usize) -> (&'static str, [f64; 3]) {
    let voices = [
        ("Oo", [300., 870., 2240.]),
        ("Ah", [730., 1090., 2440.]),
        ("Ee", [270., 2290., 3010.]),
    ];
    let offset = match (rank, count) {
        (0, _) => 0,
        (1, 3) => 2,
        _ => 1,
    };
    voices[(pick + offset) % 3]
}

/// Roles follow the allowed panels in physical order. With two panels,
/// preserve the contrast between the first and last envelopes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum BloomLayer {
    Pluck,
    Body,
    Swell,
}

impl BloomLayer {
    fn at(rank: usize, count: usize) -> Self {
        match (rank, count) {
            (0, _) => Self::Pluck,
            (1, 3) => Self::Body,
            _ => Self::Swell,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Pluck => "Pluck",
            Self::Body => "Body",
            Self::Swell => "Swell",
        }
    }

    // Envelope settings use the ranges in curves::EM_ATTACK, EM_DECAY
    // and EM_RELEASE. Preserve oscillator, resonance, tuning and routing.
    fn controls(self, pick: usize) -> [u8; 5] {
        // Cutoff, attack, decay, sustain, release.
        let variants = match self {
            Self::Pluck => [[91, 26, 51, 0, 32], [84, 29, 57, 0, 40], [77, 34, 65, 0, 50]],
            Self::Body => [[72, 54, 62, 30, 51], [66, 63, 72, 40, 64], [61, 72, 81, 48, 75]],
            Self::Swell => [[59, 72, 74, 72, 69], [52, 79, 82, 80, 80], [47, 83, 88, 86, 89]],
        };
        variants[pick]
    }
}

struct Review {
    base: HardwarePatch,
    expected: HardwarePatch,
    revision: u64,
    route: u64,
    panic: u64,
    applied: bool,
    // Include controls a later variation puts back at the original value.
    // Looking only at the latest diff from base would miss an unsent return.
    touched: Vec<(CcTarget, u8)>,
    audition: Option<String>,
    pitch: Option<pitch::Plan>,
    comparison: std::sync::OnceLock<evolution::Comparison>,
}

// Only editor state. Keeping a choice does not save a preset or confirm a
// hardware write. Don't keep the review's audio analysis after leaving it.
struct KeptChoice {
    name: &'static str,
    original: HardwarePatch,
    choice: HardwarePatch,
    revision: u64,
    route: u64,
    panic: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InEditor {
    Choice,
    Original,
}

impl KeptChoice {
    fn new(review: Review, name: &'static str) -> Self {
        Self {
            name,
            original: review.base,
            choice: review.expected,
            revision: review.revision,
            route: review.route,
            panic: review.panic,
        }
    }

    fn in_editor(&self, st: &SynthEngineState, route: u64, panic: u64) -> Option<InEditor> {
        if self.route != route || self.panic != panic || st.run_going()
            || st.history.latest_edit() != Some(self.revision)
        {
            return None;
        }
        // Check both ends. With Find closed, a physical knob turn followed
        // by Undo can leave the original visible but put a new sound on Redo.
        match st.history.len().1 {
            0 if st.live_patch == self.choice && st.history.undo_target() == Some(&self.original) => {
                Some(InEditor::Choice)
            }
            1 if st.live_patch == self.original && st.history.redo_target() == Some(&self.choice) => {
                Some(InEditor::Original)
            }
            _ => None,
        }
    }
}
type Fit = ([u8; 4], f64, usize);

struct SectionAnalysis {
    span: ReferenceSpan,
    result: Option<(Fit, evolution::PathFit)>,
}

enum ReferenceError {
    Missing(String),
    Message(String),
}

#[derive(Default)]
struct Reference {
    enabled: bool,
    picker: Option<Receiver<std::path::PathBuf>>,
    path: String,
    fit: Option<Fit>,
    motion: evolution::PathFit,
    takes: returns::Comparison,
    keys: keys::Keys,
    cursor: usize,
    motion_name: String,
    response: response::Response,
    span: Option<ReferenceSpan>,
    pending: Option<Receiver<Result<SectionAnalysis, ReferenceError>>>,
    error: Option<ReferenceError>,
}
impl Reference {
    fn show(&mut self, ui: &mut Ui, phrases: Option<&ps3300_core::phrase::Store>) -> bool {
        let mut changed = false;
        use crate::app::pick_file;
        if self.takes.open {
            self.takes.show(ui, &self.motion, &self.path, self.span, &mut self.cursor);
            return false;
        }
        if self.keys.open {
            self.keys.show(ui, phrases);
            return false;
        }
        ui.label("1   Choose a WAV or paste its path. Analysis is silent and stays on this Mac.");
        let mut picked = false;
        if let Some(rx) = &self.picker {
            match rx.try_recv() {
                Ok(path) => {
                    self.path = path.to_string_lossy().into_owned();
                    picked = true;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.label("Choosing a recording…");
                    return false;
                }
                Err(_) => {}
            }
            self.picker = None;
        }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(analysis)) => {
                    self.span = Some(analysis.span);
                    if let Some((fit, motion)) = analysis.result {
                        self.fit = Some(fit);
                        self.motion = motion;
                    } else {
                        let why = if analysis.span.last > 0 {
                            "No steady pitch to match here. Try another section. Play it from the keys takes any sound."
                        } else {
                            "No steady pitch to match here. Play it from the keys takes any sound."
                        };
                        self.error = Some(ReferenceError::Message(why.into()));
                    }
                }
                Ok(Err(err)) => self.error = Some(err),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some(ReferenceError::Message("Reading the recording stopped. Click Analyze path to try again.".into()));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return false;
                }
            }
            self.pending = None;
            changed = true;
        }
        let mut typed = home_short::shown(&self.path);
        let shortened = typed != self.path;
        let mut field = egui::TextEdit::singleline(&mut typed)
            .hint_text("Paste local WAV path")
            .desired_width(f32::INFINITY)
            .show(ui);
        let mut path_field = field.response.response.accessible_name("Reference WAV path");
        if shortened {
            path_field = path_field.on_hover_text(&self.path);
        }
        if path_field.changed() {
            self.path = home_short::whole(&typed);
            if home_short::shown(&self.path) != typed {
                // Drawn again before it is on screen.
                ui.ctx().request_discard("a whole path was pasted");
            }
            self.span = None;
            self.fit = None;
            self.takes = Default::default();
            self.motion = Default::default();
            self.motion_name.clear();
            self.error = None;
            changed = true;
        }
        let analyze = ui
            .horizontal_wrapped(|ui| {
                if pick_file::HAS_DIALOG && ui.button("Choose WAV…").clicked() {
                    self.picker =
                        pick_file::wav(ui.ctx(), "Choose a reference to analyze in Find a Sound");
                    if self.picker.is_none() {
                        self.error = Some(ReferenceError::Message("Paste a local path instead.".into()));
                    }
                }
                let analyze = ui.add_enabled(
                    !self.path.trim().is_empty(),
                    egui::Button::new("Analyze path"),
                )
                .clicked();
                let keys = egui::Button::new(RichText::new("Play it from the keys").color(VFD_CYAN));
                if ui.add_enabled(!self.path.trim().is_empty() && self.picker.is_none(), keys)
                    .on_hover_text("Have the synth play this sound itself, from any key. Silent until you play it.")
                    .clicked()
                {
                    self.keys.open_on(self.path.trim().trim_matches('"'), phrases);
                }
                if self.motion.ready() && self.picker.is_none()
                    && ui.button("Compare takes").on_hover_text("Check saved A and B recordings against this section. Silent.").clicked()
                {
                    self.takes.open = true;
                }
                analyze
            })
            .inner;
        let mut section = None;
        if !picked && !analyze && self.picker.is_none()
            && let Some(span) = self.span.filter(|s| s.last > 0)
        {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(span.index > 0, egui::Button::new("Earlier section")).clicked() {
                    section = Some(span.index.saturating_sub(1));
                }
                ui.colored_label(VFD_CYAN, format!("{:.1} to {:.1} s", span.start_s, span.end_s));
                if ui.add_enabled(span.index < span.last, egui::Button::new("Later section")).clicked() {
                    section = Some(span.index + 1);
                }
            });
        }
        if picked || analyze || section.is_some() {
            self.takes = Default::default();
            let path = std::path::PathBuf::from(self.path.trim().trim_matches('"'));
            self.span = None;
            self.cursor = 0;
            self.fit = None;
            self.motion = Default::default();
            self.motion_name.clear();
            self.error = None;
            changed = true;
            let (tx, rx) = mpsc::channel();
            if std::thread::Builder::new()
                .name("reference-tone".into())
                .spawn(move || {
                    // The reader returns text. Check a failed path on the worker so
                    // a localized OS message or a format error can't decide the remedy.
                    let read = ps3300_audio::wav::reference_section(&path, section).map_err(|why| {
                        if matches!(path.try_exists(), Ok(false)) {
                            tracing::warn!("Find a Sound could not analyze the WAV because the file was not found. {why}");
                            ReferenceError::Missing(why)
                        } else {
                            tracing::warn!("Find a Sound could not analyze the WAV. {why}");
                            ReferenceError::Message(why)
                        }
                    });
                    let result = read.map(|(span, detail)| {
                        let result = detail.map(|(goal, n, frames)| {
                            let (cc, err) = ps3300_core::voice_match::reference::fit(goal);
                            ((cc, err, n), evolution::learn(&frames, goal))
                        });
                        SectionAnalysis { span, result }
                    });
                    let _ = tx.send(result);
                })
                .is_ok()
            {
                self.pending = Some(rx);
                ui.ctx().request_repaint();
            } else {
                self.error = Some(ReferenceError::Message("Could not start analysis.".into()));
            }
        }
        match &self.error {
            Some(ReferenceError::Missing(detail)) => {
                let help = if pick_file::HAS_DIALOG {
                    "WAV not found. Click Choose WAV… to find the file."
                } else {
                    "WAV not found at this path."
                };
                ui.colored_label(WARN_ORANGE, help).on_hover_text(detail);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Replace path").clicked() {
                        path_field.request_focus();
                        let all = egui::text::CCursorRange::select_all_str(&typed);
                        field.state.cursor.set_char_range(Some(all));
                        field.state.store(ui.ctx(), path_field.id);
                    }
                    ui.label("Paste the new path, then click Analyze path.");
                });
            }
            Some(ReferenceError::Message(why)) => {
                home_short::label(ui, Some(WARN_ORANGE), why);
            }
            None => {}
        }
        if let Some((_, err, n)) = self.fit {
            if let Some(at) = self.span.filter(|s| s.last > 0).and_then(|s| s.first_pitch_s) {
                ui.label(format!("First pitch near {at:.1} s"));
            }
            ui.label(format!(
                "{n} voiced frames · static estimate {err:.1} dB RMS"
            ));
            if self.motion.ready() {
                self.motion.timeline(ui, &mut self.cursor);
                ui.label("2   Keep panels protected for a single tone, or allow all three to hear the sound evolve.");
            } else {
                ui.label("2   Review the steady tone below. For movement on three panels, use at least 600 ms after the first voiced sound.");
            }
            ui.label("How is this estimated?").on_hover_text("Up to 15 s of tone and 4 s of movement. Analyze path skips long quiet openings. Sections overlap by 4 s. The static estimate assumes LEFT sawtooth at C3. Lower error is closer.");
        }
        changed
    }
}
/// Keep the panel legend and the hover on the physical control in the
/// same units as the editor. Adjacent exact values can share one CC.
#[derive(Clone, Copy)]
pub(in crate::app) enum DialChange {
    Midi(u8, u8),
    Exact(u16, u16),
}

impl std::fmt::Display for DialChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Midi(a, b) => write!(f, "{a} to {b}"),
            Self::Exact(a, b) => write!(f, "{a} to {b} / 1023"),
        }
    }
}

pub(super) struct Finder {
    profiles: Option<ps3300_core::profile::ProfileStore>,
    trial: Option<exact::Trial>,
    precision: bool,
    pressure: pressure::Shape,
    pressure_r2: bool,
    sieve: Option<sieve::View>,
    detail: exact::Detail,
    fine: Option<(usize, u16)>,
    marks: Vec<(usize, u8, DialChange)>,
    tuning_marks: Vec<(usize, u8)>,
    // None outside mixer setup. Some(empty) keeps the close-up stable
    // while the last knob passes the comparison threshold.
    mixer_marks: Option<Vec<u8>>,
    mixer_open: bool,
    reference: Reference,
    dashboard: bool,
    individual: individual::Individual,
    inspect: bool,
    survey: bool,
    phrase: String,
    protect: [bool; 3],
    /// What the player keeps as it is, read each frame: no idea here moves it.
    pins: Vec<ps3300_core::keep::Pin>,
    dial: bool,
    index: usize,
    low: u8,
    high: u8,
    pick: usize,
    review: Option<Review>,
    kept: Option<KeptChoice>,
    copy_name: String,
    message: String,
}
impl Default for Finder {
    fn default() -> Self {
        Self::at(None, None)
    }
}

impl Finder {
    pub(super) fn at(data_dir: Option<&std::path::Path>, profiles: Option<ps3300_core::profile::ProfileStore>) -> Self {
        let (index, low, high) = CUTOFF_LESSON;
        Self {
            profiles,
            marks: Vec::new(),
            tuning_marks: Vec::new(),
            mixer_marks: None,
            mixer_open: false,
            trial: None,
            precision: false,
            pressure: Default::default(),
            pressure_r2: false,
            sieve: None,
            detail: Default::default(),
            fine: None,
            reference: Reference { response: response::Response::at(data_dir), ..Default::default() },
            dashboard: false,
            individual: individual::Individual::at(data_dir),
            inspect: true,
            survey: false,
            phrase: "Duck quack".into(),
            protect: [false, true, true],
            pins: Vec::new(),
            dial: false,
            index,
            low,
            high,
            pick: 1,
            review: None,
            kept: None,
            copy_name: String::new(),
            message: String::new(),
        }
    }
}
impl Finder {
    /// `shown` says whether Find a Sound is the page on screen. A recording being fitted for the keys
    /// is given up once its page is not.
    pub(super) fn rest_unless_shown(&mut self, shown: bool) {
        if !(shown && self.reference.enabled) {
            self.reference.keys.halt();
        }
    }

    fn static_copy(&self, d: Direction, patch: &HardwarePatch) -> PresetFile {
        let family = match d {
            Direction::Linger => "Linger",
            Direction::Quack => "Duck",
            Direction::Shimmer => "Shimmer",
            Direction::Soft => "Warm",
            Direction::Relay => "Cascade",
            Direction::Bloom => "Bloom",
            Direction::Choir => "Choir",
            Direction::Sample(_) => "WAV tone",
            Direction::Dial => DIALS[self.index].1,
        };
        let title = format!("{family} {}", d.names()[self.pick]);
        let name = if self.copy_name.trim().is_empty() { &title } else { self.copy_name.trim() };
        let mut file = PresetFile::from_hardware(name, &format!("Find a Sound · {title}"), patch);
        file.program_slot = None;
        file.category = "Find a Sound".into();
        file
    }

    fn draft(&self, d: Direction, base: &HardwarePatch) -> HardwarePatch {
        self.variation(d, base, self.pick)
    }

    fn variation(&self, d: Direction, base: &HardwarePatch, n: usize) -> HardwarePatch {
        let mut out = self.standard_variation(d, base, n);
        if let Some(model) = self.individual.selected() {
            for (i, row) in out.panels.iter_mut().enumerate() {
                if !self.protect[i] {
                    model.shape(i, d, n, row);
                }
            }
        }
        self.pins.iter().for_each(|pin| pin.put_back(&mut out, base));
        out
    }

    fn standard_variation(&self, d: Direction, base: &HardwarePatch, n: usize) -> HardwarePatch {
        let mut out = base.clone();
        let mut rank = 0;
        let count = self.protect.iter().filter(|v| !**v).count();
        for (i, row) in out.panels.iter_mut().enumerate() {
            if self.protect[i] {
                continue;
            }
            let mut set = |c: u8, v: u8| row[c as usize] = v;
            match d {
                Direction::Linger => {
                    let start = base.panels[i][pn::EM_RELEASE as usize];
                    let range = (127 - start).min(48);
                    set(pn::EM_RELEASE, start + [range / 4, range / 2, range][n]);
                }
                Direction::Quack => {
                    set(pn::DLPF_CUTOFF, 112);
                    set(pn::DLPF_PEAK, 12);
                    set(pn::DLPF_EXPAND, [93, 102, 110][n]);
                    set(pn::EM_ATTACK, 12);
                    set(pn::EM_DECAY, [47, 59, 70][n]);
                    set(pn::EM_SUSTAIN, 0);
                    set(pn::EM_RELEASE, 29);
                    set(pn::RESO_INT, 39);
                    set(pn::RESO_MG2_MOD, 0);
                    for (cc, v) in [pn::RESO_1, pn::RESO_2, pn::RESO_3]
                        .into_iter()
                        .zip([[63, 80, 96], [54, 76, 90], [45, 69, 82]][n])
                    {
                        set(cc, v)
                    }
                }
                Direction::Shimmer => {
                    set(pn::RESO_INT, 33);
                    set(pn::RESO_1, 52);
                    set(pn::RESO_2, 77);
                    set(pn::RESO_3, 94);
                    set(pn::RESO_MG2_MOD, 127);
                    set(pn::MG2_FREQ, [2, 6, 13][n] + i as u8);
                }
                Direction::Soft => {
                    set(pn::DLPF_CUTOFF, [59, 48, 40][n]);
                    set(pn::DLPF_EXPAND, 0);
                    set(pn::EM_ATTACK, [40, 61, 78][n]);
                    set(pn::EM_RELEASE, [44, 59, 76][n]);
                }
                Direction::Choir => {
                    let (_, hz) = choir_voice(n, rank, count);
                    for (b, cc) in [pn::RESO_1, pn::RESO_2, pn::RESO_3].into_iter().enumerate() {
                        set(cc, (curves::RESO[b].inverse(hz[b]).knob * 127.).round() as u8);
                    }
                    set(pn::RESO_MG2_MOD, 0);
                    set(pn::RESO_INT, 78);
                    set(pn::DLPF_CUTOFF, 90);
                    set(pn::DLPF_EXPAND, 0);
                    set(pn::DLPF_MOD_ON, 0);
                    let envelope = match (rank, count) {
                        (0, 1) => [44, 69, 89, 58],
                        (0, _) => [37, 72, 12, 45],
                        (1, 3) => [61, 78, 32, 57],
                        _ => [76, 83, 84, 70],
                    };
                    for (cc, value) in [pn::EM_ATTACK, pn::EM_DECAY, pn::EM_SUSTAIN, pn::EM_RELEASE]
                        .into_iter().zip(envelope)
                    {
                        set(cc, value);
                    }
                }
                Direction::Bloom => {
                    let controls = BloomLayer::at(rank, count).controls(n);
                    for (cc, value) in [pn::DLPF_CUTOFF, pn::EM_ATTACK, pn::EM_DECAY, pn::EM_SUSTAIN, pn::EM_RELEASE]
                        .into_iter().zip(controls)
                    {
                        set(cc, value);
                    }
                }
                Direction::Relay => {
                    let r = if n == 1 { count - 1 - rank } else { rank };
                    set(
                        pn::EM_ATTACK,
                        [[24, 68, 81], [24, 68, 81], [61, 82, 101]][n][r],
                    );
                }
                Direction::Sample([a, b, c, cut]) => {
                    set(pn::DLPF_PEAK, 0);
                    set(pn::DLPF_EXPAND, 0);
                    set(pn::DLPF_MOD_ON, 0);
                    set(pn::RESO_MG2_MOD, 0);
                    set(pn::RESO_1, a);
                    set(pn::RESO_2, b);
                    set(pn::RESO_3, c);
                    set(
                        pn::DLPF_CUTOFF,
                        cut.saturating_add([0, 6, 12][n]).saturating_sub(6).min(127),
                    );
                    set(pn::EM_ATTACK, 38);
                    set(pn::EM_DECAY, 68);
                    set(pn::EM_SUSTAIN, 97);
                    set(pn::EM_RELEASE, 38);
                    set(pn::RESO_INT, 127);
                }
                Direction::Dial => set(
                    DIALS[self.index].0,
                    [self.low, self.low.midpoint(self.high), self.high][n],
                ),
            }
            if matches!(d, Direction::Sample(_) | Direction::Quack)
                && base.panels[i][pn::DLPF_PEAK as usize] >= 89
            {
                row[pn::DLPF_PEAK as usize] = base.panels[i][pn::DLPF_PEAK as usize];
                row[pn::RESO_INT as usize] = row[pn::RESO_INT as usize].min(88);
            }
            rank += 1;
        }
        out
    }

    fn compare_ideas(&self, ui: &mut Ui, d: Direction, base: &HardwarePatch) -> Option<usize> {
        let mut choice = None;
        let variants = [0, 1, 2].map(|n| self.variation(d, base, n));
        ui.small("Select a column heading to review that idea silently. Only differences are shown, in MIDI steps from 0 to 127.");
        for (i, unit) in UNITS.iter().enumerate() {
            if self.protect[i] {
                continue;
            }
            ui.colored_label(PANEL_COLORS[i], *unit);
            let mut shown = false;
            egui::Grid::new(("idea-choices", i))
                .min_col_width(25.)
                .spacing([8., 3.])
                .striped(true)
                .show(ui, |ui| {
                    let cell = |ui: &mut Ui, j: usize, text: &str| {
                        let label = RichText::new(text).small();
                        ui.label(if j == self.pick { label.strong().color(KORG_ORANGE) } else { label });
                    };
                    ui.small("Control");
                    ui.small("Start");
                    for (j, name) in d.names().iter().enumerate() {
                        if ui.selectable_label(j == self.pick, RichText::new(*name).small()).clicked() {
                            choice = Some(j);
                        }
                    }
                    ui.end_row();
                    for (cc, before) in base.panels[i].iter().enumerate() {
                        let values = variants.each_ref().map(|v| v.panels[i][cc]);
                        if values == [values[0]; 3] {
                            continue;
                        }
                        shown = true;
                        ui.small(control_name(cc as u8)).on_hover_text(format!("CC {cc}"));
                        ui.small(before.to_string());
                        for (j, v) in values.iter().enumerate() {
                            cell(ui, j, &v.to_string());
                        }
                        ui.end_row();
                    }
                });
            if !shown {
                ui.small("All three ideas use the same settings on this panel.");
            }
        }
        ui.small("Open Exact changes to see every change from the starting sound.");
        choice
    }
}
enum LiveChoice {
    Switch(usize),
    Return,
    Keep,
}

impl Finder {
    fn live_choices(
        &self,
        ui: &mut Ui,
        d: Direction,
        r: &Review,
        image: Option<&ps3300_midi::sysex::ProgramImage>,
        blocked: Option<&str>,
    ) -> Option<LiveChoice> {
        let sent = image.is_some_and(|img| r.settled(img));
        let ready = sent && blocked.is_none();
        let names = d.names();
        if sent {
            ui.colored_label(VFD_CYAN, format!("{} · sent · play your keys", names[self.pick]));
        } else {
            ui.colored_label(VFD_CYAN, "Waiting for the MIDI worker…");
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
        let mut action = None;
        let mut reason = None;
        // Keep the hit targets in place through a key press, a slow send or a
        // different name. Put changing help and the synth input's meter below them.
        ui.horizontal(|ui| {
            let size = egui::vec2((ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3., 32.);
            for (i, name) in names.into_iter().enumerate() {
                if i == self.pick {
                    ui.add(egui::Button::new(RichText::new(name).strong().color(KORG_ORANGE))
                        .min_size(size).stroke(egui::Stroke::new(1., KORG_ORANGE)).sense(egui::Sense::hover()));
                    continue;
                }
                let candidate = self.variation(d, &r.base, i);
                let distinct = candidate != r.expected && candidate != r.base;
                let issue = image.and_then(|img| check_controls(img, &r.expected, &candidate).err());
                let button = ui.add_enabled(ready && distinct && issue.is_none(),
                    egui::Button::new(format!("Try {name}")).min_size(size));
                if button.clicked() {
                    action = Some(LiveChoice::Switch(i));
                } else if !distinct {
                    button.on_disabled_hover_text("This matches the current or original sound.");
                } else if ready && let Some(issue) = issue {
                    let why = match issue {
                        EditBlock::Waiting => format!("{name} is waiting for a control to settle."),
                        EditBlock::Fine { panel, cc, raw } => format!(
                            "{name} would round {} {} at {raw}/1023.",
                            panel.map_or("Mixer", |i| UNITS[i]), control_name(cc)),
                    };
                    button.on_disabled_hover_text(&why);
                    reason.get_or_insert(why);
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.add_enabled(ready, egui::Button::new("Return to original")).clicked() {
                action = Some(LiveChoice::Return);
            }
            if ui.button("Keep edit").clicked() {
                action = Some(LiveChoice::Keep);
            }
        });
        if let Some(why) = blocked.or(reason.as_deref()) {
            ui.colored_label(WARN_ORANGE, why);
        } else {
            ui.small("Try another idea between notes. One Undo returns to your starting sound.");
        }
        action
    }
}

impl Review {
    // A guarded preview is a gesture in the undo stack. Accept exactly
    // that gesture once, after the full original patch has returned.
    fn resume(&mut self, st: &SynthEngineState) -> bool {
        if let Some(name) = self.audition.take() {
            if self.applied
                || st.live_patch != self.base
                || st.history.revision() != self.revision.wrapping_add(1)
                || st.history.recent_labels(1) != [format!("Trajectory: {name}")]
            {
                return false;
            }
            self.revision = st.history.revision();
        }
        self.matches(st)
    }
    fn matches(&self, st: &SynthEngineState) -> bool {
        st.live_patch == self.expected && st.history.revision() == self.revision
    }
    fn settled(&self, image: &ps3300_midi::sysex::ProgramImage) -> bool {
        self.touched.iter().all(|&(t, c)| image.holds(t, c, self.expected.get(t, c)))
    }
    fn commit(
        &mut self,
        st: &mut SynthEngineState,
        next: &HardwarePatch,
    ) -> Result<(), &'static str> {
        if !self.matches(st) || st.run_going() || !st.limiter.speaker_saver {
            return Err("Control changed. Start a fresh review with Speaker saver on.");
        }
        let mut checked = next.clone();
        st.limiter.enforce(&mut checked);
        if &checked != next {
            return Err("Speaker saver would alter this choice. No edit made.");
        }
        if self.applied && st.history.recent_labels(1) != ["Find a Sound"] {
            return Err("The original is no longer the last edit.");
        }
        let changes: Vec<_> = next.diff(&self.expected).collect();
        if changes.is_empty() {
            return Err("Already at these settings.");
        }
        if self.applied && next == &self.base {
            st.undo();
        } else {
            for &(t, c, _) in &changes {
                st.hands.touched(t, c, Instant::now());
            }
            // One gesture. A switch moves directly from the current settings
            // to a new draft of the original, without sending the original first.
            if self.applied {
                st.set_ccs_live(&changes);
            } else {
                st.edit("Find a Sound", |p| *p = next.clone());
            }
        }
        for (t, c, _) in changes {
            if !self.touched.contains(&(t, c)) {
                self.touched.push((t, c));
            }
        }
        self.applied = next != &self.base;
        self.expected = st.live_patch.clone();
        self.revision = st.history.revision();
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::app) enum Goal {
    Describe,
    Recording,
    Dial,
    LearnCutoff,
    Survey,
    Timing,
    Motion,
    Teach,
    Ratings,
    Map,
    Measure,
    Instrument,
    Drift,
    SetUpXY,
    Assistant,
}
impl Finder {
    fn select_goal(&mut self, goal: Goal) {
        self.dashboard = matches!(goal, Goal::Survey | Goal::Timing);
        self.inspect = goal == Goal::Survey;
        self.dial = matches!(goal, Goal::Dial | Goal::LearnCutoff);
        if goal == Goal::LearnCutoff {
            // Leave the 10-bit draft in detail. Switching back to it
            // rechecks the patch, history, route and protected panels.
            self.precision = false;
            (self.index, self.low, self.high) = CUTOFF_LESSON;
        }
        self.reference.enabled = goal == Goal::Recording;
        self.pick = 1;
        self.review = None;
        self.kept = None;
        self.message.clear();
        // Stay on the first available panel. Never unlock an explicitly
        // protected panel or carry a full ensemble into a new task.
        if let Some(i) = self.protect.iter().position(|locked| !locked) {
            self.protect = std::array::from_fn(|j| j != i);
        }
    }
}
impl Ps3300App {
    #[cfg(test)]
    pub(crate) fn test_reference_path(&mut self, path: &std::path::Path) {
        self.open_goal(Goal::Recording);
        self.lab.finder.reference.path = path.to_string_lossy().into_owned();
    }

    /// Play this sound on the recording that is chosen.
    #[cfg(test)]
    pub(crate) fn test_open_keys(&mut self) {
        let path = self.lab.finder.reference.path.clone();
        self.lab.finder.reference.keys.open_on(&path, None);
    }

    #[cfg(test)]
    pub(crate) fn test_paired_survey(&mut self) {
        self.lab.finder.individual = individual::Individual::with_motion_survey();
    }

    #[cfg(test)]
    pub(crate) fn test_pitch_reference(&mut self) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
        let (goal, n, frames) = ps3300_audio::wav::reference_detail(&path).unwrap();
        self.test_reference_path(std::path::Path::new("paired_A.wav"));
        self.test_paired_survey();
        let (cc, err) = ps3300_core::voice_match::reference::fit(goal);
        let reference = &mut self.lab.finder.reference;
        reference.fit = Some((cc, err, n));
        reference.motion = evolution::learn(&frames, goal);
    }

    #[cfg(test)]
    pub(crate) fn test_survey_reference(&mut self) {
        self.test_pitch_reference();
        let finder = &mut self.lab.finder;
        finder.reference.motion.set_survey_targets();
    }

    #[cfg(test)]
    pub(crate) fn test_missing_survey(&mut self, path: &std::path::Path) -> serde_json::Value {
        self.test_survey_reference();
        self.test_survey_path(path)
    }

    #[cfg(test)]
    pub(crate) fn test_survey_path(&mut self, path: &std::path::Path) -> serde_json::Value {
        self.lab.finder.individual = individual::Individual::from_test_path(path);
        individual::motion_report()
    }

    #[cfg(test)]
    pub(crate) fn test_wav_choice(&self) -> (&str, bool) {
        let f = &self.lab.finder;
        assert!(f.reference.fit.is_some() && f.reference.motion.ready());
        (&f.reference.path, f.individual.selected().is_some())
    }

    pub(in crate::app) fn open_goal(&mut self, goal: Goal) {
        use Goal::*;
        if !self.lab_ready() {
            return;
        }
        if self.exact_trial() || self.lab.finder.review.as_ref().is_some_and(|r| r.applied) {
            self.lab.page = Page::Find;
            self.notify("Keep or undo your current sound before moving on.");
            return;
        }
        self.lab.discovery.message.clear();
        match goal {
            Describe | Recording | Dial | LearnCutoff | Survey | Timing => {
                self.lab.finder.select_goal(goal);
                self.lab.page = Page::Find;
            }
            Teach => self.lab.page = Page::Teach,
            Motion | Ratings => {
                self.lab.discovery.focus_motion = goal == Motion;
                self.lab.open_discover();
            }
            Map => {
                self.lab.page = Page::Map;
                self.lab.load();
            }
            Measure => self.lab.open_measure(),
            Instrument | Drift => {
                self.lab.open_instrument();
                if goal == Drift {
                    self.lab.instrument.tab_drift();
                }
            }
            SetUpXY => self.lab.page = Page::PinPad(PadOrigin::MySynth),
            Assistant => self.open_idea_editor(),
        }
    }
    pub(in crate::app) fn open_find(&mut self) {
        if self.lab_ready() {
            self.lab.page = Page::Find;
        }
    }
    fn lab_ready(&mut self) -> bool {
        self.lab.open = true;
        if self.lab.sweep.playing()
            || self.lab.tracker.active()
            || self.lab.pin_pad.is_some()
            || self.lab.reviewed.is_some()
            || self.lab.sketch.review_pending()
        {
            self.notify("Finish the current review first.");
            return false;
        }
        true
    }
    fn ready_find(&self) -> Result<(), &'static str> {
        let s = self.engine.status();
        if !s.on_hardware()
            || !s.mode_detected
            || !s.capabilities.as_ref().is_some_and(|c| c.is_ps3300)
            || !self.engine.worker_status().alive
        {
            return Err("Wait for the PS-3300 connection and mode check.");
        }
        if !self.engine.read(|s| s.limiter.speaker_saver) {
            return Err("Turn on Speaker saver before trying a sound.");
        }
        if self.engine.control_status().lease.is_some()
            || self.guard_server.as_ref().is_some_and(|server| server.active_job_summary().is_some())
        {
            return Err("Finish the current session or job before changing the sound.");
        }
        if self.comparing()
            || self.slot_write.is_some()
            || self.engine.program_change_pending().is_some()
            || s.trajectory.is_some()
            || s.midi_playback.is_some()
            || self.engine.policy_status().is_some()
            || !s.held_notes.is_empty()
            || !s.keyboard_notes_seen.held.is_empty()
            || s.audition.is_some_and(|a| a.until_ms > now_ms())
        {
            return Err("Release the keys and finish playback, Stage, A/B or WRITE first.");
        }
        if self.hub.call_output().is_some() && !self.hub.call_private() {
            return Err("Mute PS-3300 Call before trying a sound.");
        }
        Ok(())
    }
    fn change_find(&mut self, next: &HardwarePatch) -> Result<(), &'static str> {
        self.ready_find()?;
        let _slot = self
            .engine
            .try_lock_slot_write()
            .ok_or("Finish WRITE first.")?;
        let r = self.lab.finder.review.as_ref().ok_or("Review again.")?;
        let image = self.sound_on_synth()?;
        if !r.settled(&image) {
            return Err("Wait for the previous changes to reach the instrument.");
        }
        check_controls(&image, &r.expected, next).map_err(|reason| match reason {
            EditBlock::Waiting => "Controls still settling. Wait and try again.",
            EditBlock::Fine { .. } => "This would replace a fine-resolution setting. Choose another control.",
        })?;
        self.touch("Find a Sound");
        self.ready_find()?;
        let r = self.lab.finder.review.as_mut().ok_or("Review again.")?;
        self.engine.write(|st| {
            if self.engine.route_generation() != r.route || self.engine.panic_count() != r.panic {
                return Err("Instrument changed. Review again.");
            }
            r.commit(st, next)
        })
    }
    pub(in crate::app) fn find_mark(&self, unit: usize, cc: u8) -> Option<DialChange> {
        if !self.lab.open || self.lab.page != Page::Find {
            return None;
        }
        self.lab.finder.marks.iter().find(|&&(p, c, _)| (p, c) == (unit, cc))
            .map(|&(_, _, change)| change)
    }

    pub(in crate::app) fn find_tuning_mark(&self, panel: usize, cc: u8) -> bool {
        self.lab.open && self.lab.page == Page::Find
            && self.lab.finder.tuning_marks.contains(&(panel, cc))
    }

    pub(in crate::app) fn find_mixer_mark(&self, cc: u8) -> bool {
        self.lab.open && self.lab.page == Page::Find
            && self.lab.finder.mixer_marks.as_ref().is_some_and(|m| m.contains(&cc))
    }

    pub(in crate::app) fn find_legend(&mut self, ui: &mut Ui, mut space: Rect, fx: &mut Fx<'_>) {
        if !self.lab.open || self.lab.page != Page::Find || space.height() < 64. {
            return;
        }
        let f = &mut self.lab.finder;
        // These two work on a file. What may change on the panels says nothing there.
        if f.reference.enabled && f.reference.keys.open {
            f.reference.keys.steps(ui, space);
            return;
        }
        if f.reference.enabled && f.reference.takes.open {
            return;
        }
        if let Some(view) = f.sieve {
            if view == sieve::View::Examples {
                sieve::example_legend(ui, space);
            } else {
                sieve::pulse_legend(ui, space);
            }
            return;
        }
        if f.mixer_marks.as_ref().is_some_and(|m| f.mixer_open || !m.is_empty())
            && space.width() >= 470. && space.height() >= 152.
        {
            let x = space.center().x;
            let y = space.top() + 17.;
            let button = Rect::from_center_size(Pos2::new(x, y), egui::vec2(142., 24.));
            let label = if f.mixer_open { "Close mixer" } else { "Mixer close-up" };
            if ui.put(button, egui::Button::new(label)).clicked() {
                f.mixer_open = !f.mixer_open;
            }
            space.min.y += 33.;
            if f.mixer_open {
                ui.painter().text(Pos2::new(x - 86., y), Align2::RIGHT_CENTER, "LIVE MIXER",
                    FontId::monospace(12.), KORG_ORANGE);
                ui.painter().text(Pos2::new(x + 86., y), Align2::LEFT_CENTER, "Monitor quietly",
                    FontId::proportional(12.), SILK_SOFT);
                let size = egui::vec2(space.width().min(630.), 116.);
                let area = Rect::from_center_size(Pos2::new(x, space.top() + size.y / 2.), size);
                self.mixer_close_up(ui, fx, area);
                return;
            }
        }
        let p = ui.painter();
        for (i, name) in UNITS.iter().enumerate() {
            let x = space.left() + (i as f32 + 0.5) * space.width() / 3.;
            let mut edits = f.marks.iter().filter(|m| m.0 == i);
            let first = edits.next();
            let (label, color) = if f.protect[i] {
                ("Protected", SILK_DIM)
            } else if first.is_some() {
                ("Marked on panel", KORG_ORANGE)
            } else {
                ("Available", VFD_CYAN)
            };
            p.text(Pos2::new(x, space.top() + 18.), Align2::CENTER_CENTER, *name, FontId::monospace(12.), PANEL_COLORS[i]);
            p.text(Pos2::new(x, space.top() + 37.), Align2::CENTER_CENTER, label, FontId::proportional(13.), color);
            if space.height() >= 84. {
                for (line, &(_, cc, change)) in first.into_iter().chain(edits).take(3).enumerate() {
                    let y = space.top() + 60. + line as f32 * 17.;
                    if y + 9. < space.bottom() {
                        let size = if matches!(change, DialChange::Exact(..)) && space.width() < 660. { 10. } else { 12. };
                        p.text(Pos2::new(x, y), Align2::CENTER_CENTER, format!("{}  {change}", control_name(cc)),
                            FontId::proportional(size), SILK_SOFT);
                    }
                }
            }
        }
    }

    pub(in crate::app) fn find_dock(&mut self, ui: &mut Ui) -> bool {
        self.lab.finder.marks.clear();
        self.lab.finder.tuning_marks.clear();
        self.lab.finder.mixer_marks = None;
        if !self.lab.open || self.lab.page != Page::Find || self.lab.sweep.playing() || self.lab.tracker.active() {
            self.lab.finder.mixer_open = false;
            return false;
        }
        let width = (ui.available_width() * 0.28).clamp(388., 440.);
        egui::Panel::right("find_dock").exact_size(width).resizable(false).show(ui, |ui| {
            let active = self.exact_trial() || self.lab.finder.review.as_ref().is_some_and(|r| r.applied);
            ui.horizontal(|ui| {
                ui.colored_label(if active { KORG_ORANGE } else { VFD_CYAN },
                    if active { "LIVE EDIT" } else { "REVIEW" });
                if ui.add_enabled(!active, egui::Button::new("Sound Lab")).clicked() {
                    self.lab.page = Page::Panels;
                }
                if ui.add_enabled(!active, egui::Button::new("Close Find")).clicked() {
                    self.lab.open = false;
                }
                if ui.button(RichText::new("PANIC").color(LED_RED)).clicked() {
                    self.panic();
                }
            });
            ui.separator();
            if self.lab.open && self.lab.page == Page::Find {
                egui::ScrollArea::vertical().id_salt("find_controls").show(ui, |ui| {
                    self.find_page(ui);
                });
            }
        });
        let f = &mut self.lab.finder;
        if f.mixer_marks.is_none() {
            f.mixer_open = false;
        }
        true
    }

    pub(super) fn find_page(&mut self, ui: &mut Ui) {
        let previous_sieve = self.lab.finder.sieve.take();
        if self.exact_trial() {
            self.run_exact(ui);
            return;
        }
        let live = self.engine.live_patch();
        self.lab.finder.pins = self.engine.read(|s| s.hands.pins().to_vec());
        let input = self.hub.input(ps3300_audio::Role::Synth);
        self.lab
            .discovery
            .observe(ui, &self.engine, &live, input.as_ref());
        if let Some(t) = self.engine.status().trajectory {
            ui.label(t.name);
            ui.add(egui::ProgressBar::new(t.progress));
            ui.ctx().request_repaint_after(Duration::from_millis(50));
            return;
        }
        let blocked = self.lab.finder.review.as_ref().filter(|r| r.applied)
            .and_then(|_| self.ready_find().err());
        let f = &mut self.lab.finder;
        let e = &self.engine;
        let kept = f.kept.as_ref().and_then(|idea| {
            let route = e.route_generation();
            let panic = e.panic_count();
            e.read(|s| idea.in_editor(s, route, panic))
        });
        if kept.is_none() {
            f.kept = None;
        }
        if f.review.as_mut().is_some_and(|r| {
            r.route != e.route_generation()
                || r.panic != e.panic_count()
                || !e.read(|s| r.resume(s))
        }) {
            f.review = None;
            f.message = "The instrument changed. Your latest settings stand. Review again.".into();
        }
        ui.colored_label(VFD_CYAN, RichText::new("FIND A SOUND").strong());
        let active = f.review.as_ref().is_some_and(|r| r.applied);
        if !active {
            let mut changed = false;
            ui.horizontal_wrapped(|ui| {
                if ui.available_width() < 414. {
                    // All six on one row in the least window.
                    ui.spacing_mut().item_spacing.x = 3.;
                    ui.spacing_mut().button_padding.x = 5.;
                }
                for (label, dial, wav) in [
                    ("Describe", false, false),
                    ("One dial", true, false),
                    ("WAV", false, true),
                ] {
                    if ui
                        .selectable_label(
                            !f.dashboard && f.dial == dial && f.reference.enabled == wav,
                            label,
                        )
                        .clicked()
                    {
                        changed = true;
                        if f.dashboard || f.dial != dial || f.reference.enabled != wav {
                            f.select_goal(if dial { Goal::Dial } else if wav { Goal::Recording } else { Goal::Describe });
                        }
                    }
                }
                if ui.selectable_label(f.dashboard, "My synth").clicked() {
                    f.dashboard = true;
                    f.reference.enabled = false;
                    f.dial = false;
                    changed = true;
                }
                // The four before it are tabs of this page. These two leave it.
                ui.separator();
                if ui.button("Sing & talk").on_hover_text("Leaves this page and opens Sing & talk").clicked() {
                    self.start.show_voice();
                }
                if ui.button("Call").on_hover_text("Leaves this page and opens Call").clicked() {
                    self.start.show_muted();
                }
            });
            if f.dashboard {
                ui.separator();
                let next = ui.horizontal_wrapped(|ui| {
                    for (name, goal) in [
                        ("Tuning & drift", Goal::Drift),
                        ("My tastes", Goal::Ratings),
                        ("Set up XY", Goal::SetUpXY),
                        ("Ask via MCP", Goal::Assistant),
                    ] {
                        let enabled = goal != Goal::Assistant || f.protect.contains(&false);
                        if ui.add_enabled(enabled, egui::Button::new(name)).clicked() {
                            return Some(goal);
                        }
                    }
                    None
                }).inner;
                if let Some(goal) = next {
                    if goal == Goal::Assistant && !self.lab.sketch.review_pending() {
                        self.lab.sketch.take_finder_text(&f.phrase, f.protect);
                    }
                    f.review = None;
                    f.kept = None;
                    f.message.clear();
                    self.open_goal(goal);
                    return;
                }
                ui.separator();
                ui.horizontal(|ui| {
                    changed |= ui
                        .selectable_value(&mut f.inspect, true, "My measurements")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut f.inspect, false, "Filter timing & scans")
                        .changed();
                    if f.inspect && ui.button("Reload")
                        .on_hover_text("Read the paired survey again and turn off Use my synth.")
                        .clicked()
                    {
                        f.individual.reload();
                    }
                });
                if f.inspect {
                    f.review = None;
                    f.individual.show(ui, &live);
                    return;
                }
                ui.colored_label(VFD_CYAN, "MY FILTER RESPONSE");
                f.reference.response.dashboard(ui, e.route_generation());
                ui.separator();
                ui.horizontal(|ui| {
                    changed |= ui
                        .selectable_value(&mut f.survey, false, "Filter steps")
                        .changed();
                    changed |= ui
                        .selectable_value(&mut f.survey, true, "Full keyboard · 45 s")
                        .changed();
                });
                ui.label(if f.survey{"49 keys, nine resonator settings and envelope tests. One panel. PANIC may leave edits. Capture separately to update the model."}else{"One quiet held note on the selected panel. Twelve filter changes. PANIC can leave edits. No program writes."});
            } else if f.reference.enabled {
                let aside = f.reference.takes.open || f.reference.keys.open;
                if f.reference.show(ui, self.guard_server.as_ref().and_then(|s| s.phrases())) {
                    changed = true;
                    if self.lab.discovery.message.starts_with("WAV ") {
                        self.lab.discovery.message.clear();
                    }
                }
                let made_by = std::mem::take(&mut f.reference.keys.made_by);
                if let Some(server) = self.guard_server.as_ref().filter(|_| !made_by.is_empty()) {
                    server.sentences_came_from(&made_by, f.reference.keys.path.as_ref());
                }
                if let Some(play) = f.reference.keys.play.take() {
                    // What the page says of the sound holds with the dials at rest and no movement on
                    // it, not as the last one left them.
                    let dials = self.stage_switch.sentence_dials();
                    let movement = self.stage_switch.movement().map(str::to_owned);
                    self.stage_switch.turn_sentence(Default::default());
                    let still = self.stage_switch.choose_movement(None);
                    match still.and_then(|()| self.stage_switch.choose_sentence(&play.name)) {
                        Ok(()) => {
                            self.start.show_sentence();
                            if play.hear {
                                // Why one cannot start is beside that page's own Hear it, with what helps.
                                let _ = self.hear_sentence();
                                return;
                            }
                        }
                        Err(why) => {
                            self.stage_switch.turn_sentence(dials);
                            // Taken back, it was on the sound that plays a moment ago.
                            let _ = self.stage_switch.choose_movement(movement.as_deref());
                            f.reference.keys.say(&why);
                        }
                    }
                }
                if aside || f.reference.takes.open || f.reference.keys.open {
                    return;
                }
            } else if !f.dial {
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut f.phrase)
                            .desired_width(f32::INFINITY)
                            .char_limit(200)
                            .hint_text("Describe a sound…"),
                    )
                    .changed();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    ui.spacing_mut().button_padding.x = 6.;
                    for (label, what) in QUICK_CHOICES {
                        if ui.button(label).on_hover_text(what).clicked() {
                            f.phrase = label.into();
                            f.pressure = Default::default();
                            f.pressure_r2 = false;
                            changed = true;
                        }
                    }
                    if ui
                        .add_enabled(f.protect.contains(&false), egui::Button::new("Ask via MCP"))
                        .clicked()
                    {
                        self.lab.sketch.take_finder_text(&f.phrase, f.protect);
                        self.lab.page = Page::Idea;
                        f.review = None;
                    }
                });
                ui.label("For a custom request, open Ask via MCP and choose Invite reply. Protected panels carry over.");
            } else {
                let has_image = e.image_on_synth().is_some();
                if has_image {
                    ui.horizontal(|ui| {
                        changed |= ui.selectable_value(&mut f.precision, false, "CC range").changed();
                        changed |= ui.selectable_value(&mut f.precision, true, "10-bit").changed();
                    });
                }
                if !has_image || !f.precision {
                    ui.horizontal_wrapped(|ui| {
                        let dial = ui.label("Dial");
                        egui::ComboBox::from_id_salt("find-dial")
                            .selected_text(DIALS[f.index].1)
                            .show_ui(ui, |ui| {
                                for (i, (_, name)) in DIALS.iter().enumerate() {
                                    changed |= ui.selectable_value(&mut f.index, i, *name).changed();
                                }
                            })
                            .response.labelled_by(dial.id);
                        let low = ui.label("Low CC");
                        changed |= ui.add(egui::DragValue::new(&mut f.low).range(0..=125)).labelled_by(low.id).changed();
                        let high = ui.label("High CC");
                        changed |= ui.add(egui::DragValue::new(&mut f.high).range(2..=127)).labelled_by(high.id).changed();
                    });
                }
            }
            let describing = !f.dashboard && !f.dial && !f.reference.enabled;
            let pressure = describing && named_comparison(&f.phrase, "Pressure Lock");
            let sieve = describing && named_comparison(&f.phrase, "Vowel Sieve");
            if !sieve && !pressure && !f.reference.enabled
                && !f.dashboard
                && (f.dial || Direction::parse(&f.phrase) != Some(Direction::Relay))
            {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Work on one panel");
                    for (i, name) in UNITS.iter().enumerate() {
                        let mask = std::array::from_fn(|j| i != j);
                        if ui
                            .selectable_label(f.protect == mask, *name)
                            .on_hover_text("Allow changes on this panel and protect both others")
                            .clicked()
                        {
                            f.protect = mask;
                            changed = true;
                        }
                    }
                });
            }
            // A steady tone can use surveyed resonators even without enough frames for motion.
            let wav_choice = f.reference.enabled && f.reference.fit.is_some();
            let wav_motion = wav_choice && f.reference.motion.ready();
            if !sieve {
                ui.horizontal(|ui| {
                    ui.label("Protect");
                    for (b, name) in f.protect.iter_mut().zip(UNITS) {
                        changed |= ui.checkbox(b, name).changed();
                    }
                    if !pressure && !f.dashboard && !f.dial && !wav_choice {
                        changed |= f.individual.choose(ui, e.route_generation());
                    }
                });
            }
            if wav_choice {
                changed |= f.individual.wav_choice(ui, e.route_generation(), wav_motion);
            }
            if (pressure || wav_motion
                || !f.dashboard
                    && !f.dial
                    && !f.reference.enabled
                    && matches!(Direction::parse(&f.phrase), Some(Direction::Relay | Direction::Bloom | Direction::Choir)))
                && f.protect.contains(&true)
                && ui
                    .button("Allow all three panels for review")
                    .on_hover_text("Clears all three Protect boxes. No sound or edits yet.")
                    .clicked()
            {
                f.protect = [false; 3];
                changed = true;
            }
            if changed {
                if self.lab.discovery.message.starts_with("Listen ·") {
                    self.lab.discovery.message.clear();
                }
                f.review = None;
                f.kept = None;
                f.message.clear();
            }
            if sieve {
                let view = f.sieve.insert(previous_sieve.unwrap_or_default());
                let card = ui.scope(|ui| {
                    changed |= view.show(ui, &live, e.image_on_synth().as_ref(), &mut f.tuning_marks);
                });
                if changed {
                    card.response.scroll_to_me(None);
                }
                return;
            }
            if pressure {
                let card = ui.scope(|ui| self.pressure_view(ui, &live, &mut changed));
                if changed {
                    card.response.scroll_to_me(None);
                }
                return;
            }
        }
        if !active && f.dial && f.precision && !f.dashboard && !f.reference.enabled {
            if let Some(home) = e.image_on_synth() {
                self.precise_controls(ui, home);
                return;
            }
            f.precision = false;
        }
        if f.reference.enabled && f.reference.fit.is_none() {
            return;
        }
        if f.dashboard {
            if f.review.is_none()
                && ui
                    .add_enabled(
                        f.protect.contains(&false),
                        egui::Button::new(if f.survey {
                            "Review 45 s survey"
                        } else {
                            "Review filter test"
                        }),
                    )
                    .clicked()
            {
                let route = e.route_generation();
                let panic = e.panic_count();
                f.review = Some(e.read(|s| Review {
                    base: s.live_patch.clone(),
                    expected: s.live_patch.clone(),
                    revision: s.history.revision(),
                    route,
                    panic,
                    applied: false,
                    touched: Vec::new(),
                    audition: None,
                    pitch: None,
                    comparison: Default::default(),
                }));
                f.message.clear();
            }
            if self.lab.discovery.message.starts_with(if f.survey {
                "Survey"
            } else {
                "WAV filter"
            }) {
                ui.label(&self.lab.discovery.message);
            }
            if !f.message.is_empty() {
                ui.colored_label(WARN_ORANGE, &f.message);
            }
            let Some(r) = &f.review else { return };
            let mut selected = None;
            ui.horizontal(|ui| {
                for (i, name) in UNITS.iter().enumerate() {
                    if ui
                        .add_enabled(
                            !f.protect[i],
                            egui::Button::new(format!(
                                "{} {name}",
                                if f.survey { "Scan" } else { "Test" }
                            )),
                        )
                        .clicked()
                    {
                        selected = Some(i);
                    }
                }
            });
            if let Some(i) = selected {
                let timing = f.reference.response.active(r.route);
                let stale = r.route != e.route_generation()
                    || r.panic != e.panic_count()
                    || !e.read(|s| r.matches(s));
                let file = if f.survey {
                    evolution::survey(&r.base, i)
                } else {
                    f.reference
                        .motion
                        .build_timed(&r.base, evolution::Mode::Probe(i), timing)
                };
                let result =
                    if stale || self.hub.call_output().is_some() && !self.hub.call_private() {
                        Err("Check instrument state and mute Call.".into())
                    } else {
                        file.and_then(|file| self.perform_motion(&live, file))
                    };
                self.lab.finder.review = None;
                self.lab.finder.message = result.err().unwrap_or_default();
            }
            return;
        }
        let Some(d) = (if f.reference.enabled {
            f.reference.fit.map(|(cc, _, _)| Direction::Sample(cc))
        } else if f.dial {
            Some(Direction::Dial)
        } else {
            Direction::parse(&f.phrase)
        }) else {
            ui.label("Try a quick choice or ask a connected assistant. No changes made.");
            return;
        };
        let count = f.protect.iter().filter(|v| !**v).count();
        if count == 0 || d == Direction::Relay && count < 2 {
            ui.label(if count == 0 {
                "All panels are protected. Uncheck a panel to work with it."
            } else {
                "Cascade needs two panels. Uncheck a second panel above."
            });
            return;
        }
        if d == Direction::Bloom {
            roles(ui, f.protect, |rank| BloomLayer::at(rank, count).name());
            ui.label(match count {
                1 => "One panel gives you the pluck. Allow a second for a swell or all three for the full Bloom.",
                2 => "Hold a key to hear the pluck turn into a swell. A third panel fills in the middle.",
                _ => "Tap a key for the pluck. Hold it to hear the layers arrive, then release for the tail.",
            });
        }
        if d == Direction::Linger && !active && !live.panels.iter().zip(f.protect)
            .any(|(row, locked)| !locked && row[pn::EM_RELEASE as usize] <= 123)
        {
            ui.label("Release is near maximum. Choose a different panel or use One dial.");
            return;
        }
        if f.dial && f.low + 1 >= f.high {
            ui.label("Choose a range with three distinct values.");
            return;
        }
        if !active && f.reference.enabled && f.reference.motion.ready() && count == 3 && !e.read(|s| s.run_going()) {
            f.mixer_marks = Some(evolution::guide_mixer(ui, &live));
        }
        if f.review.is_none()
            && ui
                .button(
                    RichText::new(if f.reference.enabled {
                        "3   Review sound • silent"
                    } else {
                        "Show three ideas"
                    })
                    .color(VFD_CYAN),
                )
                .clicked()
        {
            let route = e.route_generation();
            let panic = e.panic_count();
            let wav = f.reference.enabled && f.reference.motion.ready();
            let mut review = e.read(|s| Review {
                base: s.live_patch.clone(),
                expected: s.live_patch.clone(),
                revision: s.history.revision(),
                route,
                panic,
                applied: false,
                touched: Vec::new(),
                audition: None,
                pitch: None,
                comparison: Default::default(),
            });
            if wav {
                review.pitch = Some(pitch::Plan::review(&review.base, e, f.profiles.as_ref()));
            }
            f.review = Some(review);
            f.kept = None;
            f.message.clear();
        }
        let Some(r) = f.review.as_mut() else {
            if f.reference.enabled && self.lab.discovery.message.starts_with("WAV ") {
                ui.label(&self.lab.discovery.message);
            }
            match (&f.kept, kept) {
                (Some(idea), Some(InEditor::Choice)) => {
                    ui.colored_label(VFD_CYAN, format!("{} in editor", idea.name));
                    ui.label("Undo returns to your original sound. Save keeps a local preset.");
                }
                (Some(idea), Some(InEditor::Original)) => {
                    ui.colored_label(VFD_CYAN, "Original in editor");
                    ui.small(format!("Redo brings back {}.", idea.name));
                }
                _ => { ui.label("Review is silent. You play the keys. No program writes."); }
            }
            if !f.message.is_empty() {
                ui.colored_label(WARN_ORANGE, &f.message);
            }
            return;
        };
        ui.separator();
        if !active && f.reference.enabled && let Some(pitch) = &mut r.pitch {
            let unlocked = !f.protect.contains(&true);
            ui.colored_label(
                VFD_CYAN,
                format!(
                    "THREE PANELS  ·  {} ms from first voiced sound",
                    f.reference.motion.duration_ms()
                ),
            );
            ui.small(if unlocked{"Compare at reduced levels with or without measured resonator adjustments. PANIC may leave edits."}else{"Uncheck all three Protect boxes and review to hear the changing vowel on three panels."});
            if !pitch.current_on(&r.base, e) {
                f.review = None;
                f.message = "Tuning changed. Review the three panel keys again.".into();
                ui.colored_label(WARN_ORANGE, &f.message);
                return;
            }
            let mut personal = f.individual.selected();
            // The review is invalidated on a new reference, patch, profile choice or route.
            let comparison = personal.map(|p| r.comparison.get_or_init(|| f.reference.motion.compare(pitch, p)));
            if unlocked && pitch.show(ui, comparison) {
                r.comparison.take();
                f.message.clear();
                return;
            }
            use evolution::Mode;
            let mut save_motion = None;
            let mut play = None;
            let mut timing = f.reference.response.active(r.route);
            if unlocked && let Some(summary) = comparison {
                f.tuning_marks = summary.guide(ui, timing);
            }
            let ready = evolution::check_comparison(&r.base, timing, pitch);
            if let Err(reason) = &ready {
                if f.mixer_marks.as_ref().is_none_or(Vec::is_empty) {
                    ui.colored_label(WARN_ORANGE, reason);
                }
            } else if let Some(summary) = comparison {
                summary.show(ui);
            }
            ui.add_enabled_ui(unlocked, |ui| {
                ui.add_enabled_ui(ready.is_ok(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("A   Play standard").on_hover_text("Follow the reference every 25 ms").clicked() {
                            play = Some(Mode::Detail);
                            personal = None;
                        }
                        let hint = if !unlocked {
                            "Allow all three panels and review again."
                        } else if let Err(reason) = &ready {
                            reason.as_str()
                        } else if comparison.is_some() {
                            "A and B have the same resonator targets. Open the comparison above for each panel."
                        } else {
                            f.individual.issue().unwrap_or("Select Use my synth for the instrument you measured, then review again.")
                        };
                        if ui.add_enabled(comparison.is_some_and(|c| c.differs()), egui::Button::new("B   Play my synth"))
                            .on_disabled_hover_text(hint).clicked() {
                            play = Some(Mode::Detail);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut f.reference.motion_name)
                            .hint_text("Name, if you like").char_limit(80).desired_width(150.));
                        let idle = self.lab.saving.is_none();
                        if ui.add_enabled(idle, egui::Button::new("Save movement A")).clicked() {
                            save_motion = Some(None);
                        }
                        if comparison.is_some_and(|c| c.differs())
                            && ui.add_enabled(idle, egui::Button::new("Save movement B")).clicked()
                        {
                            save_motion = Some(personal);
                        }
                    });
                    ui.label("Save silently. Recall starts the full patch and movement. Play your own keys. No recording or test notes saved.");
                });
                ui.collapsing("More playback & filter tests",|ui|{
                ui.horizontal(|ui|{
                if ui.button("Steady tone").clicked(){play=Some(Mode::Fixed)}
                if ui.button("Slower updates · 50 ms").clicked(){play=Some(Mode::Motion)}
                });
                ui.horizontal(|ui| {
                    ui.label("Test filter steps");
                    for (i, unit) in UNITS.iter().enumerate() {
                        if ui
                            .button(*unit)
                            .on_hover_text(
                                "One quiet held note with 12 cutoff changes on this panel only",
                            )
                            .clicked()
                        {
                            play = Some(Mode::Probe(i))
                        }
                    }
                });
            timing=f.reference.response.show(ui,r.route);
            });
            });
            if self.lab.discovery.message.starts_with("WAV ") {
                ui.label(&self.lab.discovery.message);
            }
            if let Some(unit) = save_motion {
                let file = f.reference.motion.motion_copy(&r.base, timing, unit, &f.reference.motion_name, pitch);
                match file.and_then(|file| save_local(ui, &self.library, file)) {
                    Ok(rx) => {
                        self.lab.saving = Some(rx);
                        f.message.clear();
                    }
                    Err(e) => f.message = e,
                }
                return;
            }
            if let Some(mode) = play {
                let file = f.reference.motion.generate(&r.base, mode, timing, personal, pitch);
                let name = file
                    .as_ref()
                    .ok()
                    .and_then(|f| f.trajectory.as_ref())
                    .map(|t| t.name.clone());
                let (plan, route, panic) = (pitch.clone(), r.route, r.panic);
                let stale = route != e.route_generation()
                    || panic != e.panic_count()
                    || !e.read(|s| r.matches(s));
                let result =
                    if stale || self.hub.call_output().is_some() && !self.hub.call_private() {
                        Err("Check instrument state and mute Call.".into())
                    } else {
                        file.and_then(|file| self.perform_motion_if(&live, file, |engine| {
                            if route != engine.route_generation() || panic != engine.panic_count()
                                || !plan.current_on(&live, engine)
                            {
                                tracing::warn!("WAV comparison refused because the tuning, route or PANIC state changed");
                                return Err("Instrument changed. Review the three panel keys again.".into());
                            }
                            Ok(())
                        }))
                    };
                if result.is_ok()
                    && let Some(r) = &mut self.lab.finder.review
                {
                    r.audition = name;
                }
                self.lab.finder.message = result.err().unwrap_or_default();
                return;
            }
            ui.separator();
            ui.colored_label(VFD_CYAN, "Static sound · play your own keys");
        }
        if !active {
            ui.horizontal(|ui| {
                for (i, name) in d.names().iter().enumerate() {
                    if ui.selectable_value(&mut f.pick, i, *name).clicked() {
                        f.message.clear();
                    }
                }
            });
        }
        if !active && d == Direction::Linger && let Some(image) = e.image_on_synth() {
            self.linger_controls(ui, image);
            return;
        }
        let Some(r) = &f.review else { return };
        if !active && let Some(pick) = ui.collapsing("Compare three ideas", |ui| {
            f.compare_ideas(ui, d, &r.base)
        }).body_returned.flatten() {
            f.pick = pick;
            f.message.clear();
        }
        let image = e.image_on_synth();
        if active {
            if let Some(action) = f.live_choices(ui, d, r, image.as_ref(), blocked) {
                let (next, pick) = match action {
                    LiveChoice::Switch(i) => (f.variation(d, &r.base, i), Some(i)),
                    LiveChoice::Return => (r.base.clone(), None),
                    LiveChoice::Keep => {
                        let name = d.names()[f.pick];
                        f.kept = f.review.take().map(|review| KeptChoice::new(review, name));
                        f.message.clear();
                        return;
                    }
                };
                self.apply_find_choice(&next, pick);
                return;
            }
            if let Some(input) = self.hub.input(ps3300_audio::Role::Synth).filter(|i| i.is_live())
                && let Ok(Some(db)) = input.checked_level(0.1)
            {
                ui.add(egui::ProgressBar::new(((db + 72.) / 72.).clamp(0., 1.))
                    .text(format!("Synth input   {db:.1} dBFS")));
                ui.ctx().request_repaint_after(Duration::from_millis(80));
            }
            ui.separator();
        }
        let patch = f.draft(d, &r.base);
        for (unit, row) in patch.panels.iter().enumerate() {
            for (cc, &new) in row.iter().enumerate() {
                let old = r.base.panels[unit][cc];
                if old != new {
                    f.marks.push((unit, cc as u8, DialChange::Midi(old, new)));
                }
            }
        }
        if d == Direction::Linger {
            ui.label(d.why());
            for &(unit, _, change) in &f.marks {
                ui.colored_label(PANEL_COLORS[unit], format!("{}   Release   {change}", UNITS[unit]));
            }
        }
        if f.individual.selected().is_some()
            && matches!(
                d,
                Direction::Sample(_) | Direction::Quack | Direction::Shimmer
            )
        {
            let standard = f.standard_variation(d, &r.base, f.pick);
            let mut adjusted = false;
            for (i, unit) in UNITS.iter().enumerate() {
                let changes = [pn::RESO_1, pn::RESO_2, pn::RESO_3, pn::EM_DECAY]
                    .into_iter()
                    .filter_map(|cc| {
                        let from = standard.panels[i][cc as usize];
                        let to = patch.panels[i][cc as usize];
                        (from != to).then(|| format!("{} {from} to {to}", control_name(cc)))
                    })
                    .collect::<Vec<_>>();
                if !changes.is_empty() {
                    ui.small(format!("Survey vs standard · {unit} · {}", changes.join(", ")));
                    adjusted = true;
                }
            }
            if !adjusted {
                ui.small("Your survey leaves this sound at the standard settings.");
            }
        }
        if d == Direction::Choir {
            roles(ui, f.protect, |rank| choir_voice(f.pick, rank, count).0);
            ui.label(if count == 1 {
                "Hold a key for one vowel. Allow more panels to change vowels while you hold."
            } else {
                "Hold one key to hear the vowels overlap in this order. The mixer and tuning stay as set."
            });
        }
        if d == Direction::Bloom && f.individual.selected().is_some() {
            let standard = BloomLayer::Pluck.controls(f.pick)[2];
            if let Some(i) = f.protect.iter().position(|locked| !locked) {
                let actual = patch.panels[i][pn::EM_DECAY as usize];
                if actual != standard {
                    ui.small(format!("My synth · {} pluck decay adjusted from {standard} to {actual} using paired readings.", UNITS[i]));
                } else {
                    ui.small("My synth · standard pluck decay retained.");
                }
            }
        }
        if !active && !f.reference.enabled {
            let mut listen = None;
            let blocked = image.as_ref().and_then(|img| preview_level_block(img, &r.base, f.protect));
            let rounds = image.as_ref().is_some_and(|img| check_controls(img, &r.base, &patch).is_err());
            ui.horizontal_wrapped(|ui| {
                ui.small("Listen first");
                for (original, label) in [(true, "Original"), (false, "Hear idea")] {
                    if ui.add_enabled(blocked.is_none() && (original || !rounds), egui::Button::new(label)).clicked() {
                        listen = Some(original);
                    }
                }
            });
            if let Some(i) = blocked {
                ui.colored_label(WARN_ORANGE, format!("Automatic playback would change the {} mixer level. Its exact setting cannot be restored by MIDI steps.", UNITS[i]));
                if !rounds {
                    ui.label("Use Try on my keys below to leave the mixer untouched. Play at your current level.");
                }
            } else {
                ui.label("One reduced-level note on unprotected panels. Controls return after 3 s. PANIC can leave edits.");
            }
            if f.dial {
                ui.label(["Lower cutoff removes high frequencies. Compare Low and High on the same note.",
                    "Higher attack makes the sound fade in more slowly.","Decay sets the time to settle from the peak toward sustain.",
                    "Higher release keeps the sound going after key-up.","Moves the first resonant band. Its strength depends on resonator intensity.",
                    "Moves the second band. Listen for a change in vowel color.","Moves the third band. Listen for a change in brightness."][f.index]);
            }
            if let Some(original) = listen {
                let label = if original {
                    "Original"
                } else {
                    d.names()[f.pick]
                };
                let file = discovery::hear(
                    &r.base,
                    if original { &r.base } else { &patch },
                    f.protect.map(|v| !v),
                    label,
                );
                let name = file
                    .as_ref()
                    .ok()
                    .and_then(|f| f.trajectory.as_ref())
                    .map(|t| t.name.clone());
                let stale = r.route != e.route_generation()
                    || r.panic != e.panic_count()
                    || live != r.base
                    || !e.read(|s| r.matches(s));
                let result = if stale {
                    Err("Review the current sound again.".into())
                } else {
                    file.and_then(|p| self.perform_motion(&live, p))
                };
                if result.is_ok()
                    && let Some(r) = &mut self.lab.finder.review
                {
                    r.audition = name;
                }
                self.lab.finder.message = result.err().unwrap_or_default();
                return;
            }
            if self.lab.discovery.message.starts_with("Listen ·") {
                ui.small(format!("Last preview · {}", self.lab.discovery.message));
                if self.lab.discovery.quiet_preview() {
                    ui.colored_label(
                        WARN_ORANGE,
                        "The synth input was quiet. Check the panel level or compare on another panel.",
                    );
                }
            }
        }
        let mut lines = vec![];
        for (i, name) in UNITS.iter().enumerate() {
            let row = &patch.panels[i];
            if f.protect[i] {
                continue;
            }
            let val = |cc: u8| f64::from(row[cc as usize]) / 127.;
            let estimate = curves::EM_ATTACK.forward(val(pn::EM_ATTACK));
            let rise = match estimate.range {
                curves::Range::Measured => format!("~{:.0} ms", estimate.value),
                _ => "outside measured range".into(),
            };
            if d != Direction::Linger {
                let changes = row.iter().zip(r.base.panels[i]).filter(|(a, b)| **a != *b).count();
                let noun = if changes == 1 { "change" } else { "changes" };
                ui.label(format!("{name}  ·  {changes} {noun}  ·  attack {rise}"));
            }
            for (cc, v) in row.iter().enumerate() {
                let old = r.base.panels[i][cc];
                if old != *v {
                    let control = control_name(cc as u8);
                    lines.push(format!("{name}  {control}  CC {cc}   {old} to {v}"));
                }
            }
        }
        ui.collapsing("Why this works", |ui| {
            ui.label(d.why());
        });
        ui.collapsing("Exact changes", |ui| {
            for l in &lines {
                ui.monospace(l);
            }
        });
        ui.separator();
        let save = ui.horizontal_wrapped(|ui| {
            ui.add(egui::TextEdit::singleline(&mut f.copy_name)
                .hint_text("Optional preset name").char_limit(80).desired_width(170.));
            let label = if self.lab.saving.is_some() { "Saving…" } else { "Save local copy" };
            ui.add_enabled(self.lab.saving.is_none(), egui::Button::new(label)).clicked()
        }).inner;
        if save {
            // Save only the immutable reviewed draft. No live edit or mark_stored.
            let file = f.static_copy(d, &patch);
            match save_local(ui, &self.library, file) {
                Ok(rx) => self.lab.saving = Some(rx),
                Err(e) => f.message = e,
            }
        }
        ui.small("Saves the full static patch, including unchanged panels. No audio, movement or program write. Duplicate names get a number.");
        let mut change = None;
        if !active {
            let ready = match image.as_ref().map(|image| check_controls(image, &r.expected, &patch)) {
                None => {
                    ui.label("Local review and saving are available. To try the edit, connect the PS-3300 and press PULL.");
                    false
                }
                Some(_) if image.as_ref().is_some_and(|img| !r.settled(img)) => {
                    ui.small("Waiting for the original controls to reach the instrument.");
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                    false
                }
                Some(Err(EditBlock::Waiting)) => {
                    ui.small("Waiting for the previous control changes to reach the instrument.");
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                    false
                }
                Some(Err(EditBlock::Fine { panel, cc, raw })) => {
                    let name = panel.map_or("Mixer", |i| UNITS[i]);
                    ui.colored_label(WARN_ORANGE, format!(
                        "{name} {} (CC {cc}) has a fine setting of {raw}/1023. This edit would round it.", control_name(cc)
                    ));
                    ui.small("A local copy stores MIDI steps. Recalling it later can round fine settings on every panel.");
                    if let Some(i) = panel
                        && !f.protect[i]
                        && let Some(detail) = exact::Detail::for_panel(i, cc)
                    {
                        ui.small("Start from the exact value. Only this dial will change.");
                        if ui.button(format!("Edit {name} {} in 10-bit", detail.name())).clicked() {
                            f.select_goal(Goal::Dial);
                            f.protect = std::array::from_fn(|j| j != i);
                            f.precision = true;
                            f.detail = detail;
                            f.marks.clear();
                            return;
                        }
                    }
                    if let Some(i) = panel && count > 1 && (d != Direction::Relay || count > 2) {
                        if ui.button(format!("Protect {name} and review again")).clicked() {
                            f.protect[i] = true;
                            f.review = None;
                            f.message = format!("{name} protected. Review the remaining panels before applying.");
                            return;
                        }
                    } else if count == 1
                        && let Some(i) = panel
                        && let Some(index) = image.as_ref().and_then(|img| alternate_dial(img, &r.expected, i))
                    {
                        let (other, label) = DIALS[index];
                        ui.small("Explore another dial on this panel without rounding the fine setting.");
                        if ui.button(format!("Review {name} {label} instead")).clicked() {
                            let value = r.base.panels[i][other as usize];
                            f.select_goal(Goal::Dial);
                            f.precision = false;
                            f.index = index;
                            f.low = value.saturating_sub(24);
                            f.high = value.saturating_add(24).min(127);
                            f.pick = if value >= 64 { 0 } else { 2 };
                            f.marks.clear();
                            f.message = format!("{name} {label} starts at {value}. Show three ideas to compare.");
                            return;
                        }
                    } else {
                        ui.small("Choose a different control or work on another panel.");
                    }
                    false
                }
                Some(Ok(())) => {
                    ui.label("Try on my keys keeps the proposed controls live until you return or undo.");
                    true
                }
            };
            if ui
                .add_enabled(
                    ready && !lines.is_empty(),
                    egui::Button::new(RichText::new("Try on my keys").color(KORG_ORANGE)),
                )
                .clicked()
            {
                change = Some(patch);
            }
        }
        if !f.message.is_empty() {
            ui.colored_label(WARN_ORANGE, &f.message);
        }
        if let Some(next) = change {
            self.apply_find_choice(&next, None);
        }
    }

    fn apply_find_choice(&mut self, next: &HardwarePatch, pick: Option<usize>) {
        let result = self.change_find(next);
        let f = &mut self.lab.finder;
        f.message = match result {
            Ok(()) => {
                // A performance kept on this sound names the recording it was found by.
                if let (Some(server), Some(r)) = (&self.guard_server, f.review.as_ref().filter(|r| r.applied && f.reference.enabled)) {
                    server.sound_came_from(f.reference.path.trim().trim_matches('"').as_ref(), &r.base);
                }
                if let Some(i) = pick {
                    f.pick = i;
                }
                if f.review.as_ref().is_some_and(|r| !r.applied) {
                    "Original settings requested.".into()
                } else {
                    String::new()
                }
            }
            Err(reason) => {
                tracing::warn!("Find a Sound refused: {reason}");
                reason.into()
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn capture(st: &SynthEngineState) -> Review {
        Review {
            base: st.live_patch.clone(),
            expected: st.live_patch.clone(),
            revision: st.history.revision(),
            route: 0,
            panic: 0,
            applied: false,
            touched: Vec::new(),
            audition: None,
            pitch: None,
            comparison: Default::default(),
        }
    }
    #[test]
    fn review_identifies_exact_fine_control_and_rechecks_after_protection() {
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex::ProgramImage;
        let mut base = HardwarePatch::default();
        let target = CcTarget::Panel(1);
        let cc = pn::EM_ATTACK;
        base.set(target, cc, 64);
        let mut image = ProgramImage::from_patch(&base);
        let mut finder = Finder { protect: [false; 3], ..Default::default() };
        let draft = finder.draft(Direction::Choir, &base);
        assert_eq!(check_controls(&image, &base, &draft), Ok(()));
        assert!(image.set_ten_bit(target, cc, 517));
        assert_eq!(image.patch().get(target, cc), 64);
        assert_eq!(check_controls(&image, &base, &draft),
            Err(EditBlock::Fine { panel: Some(1), cc, raw: 517 }));
        finder.protect[1] = true;
        let safe = finder.draft(Direction::Choir, &base);
        assert_eq!(safe.panels[1], base.panels[1]);
        assert_eq!(check_controls(&image, &base, &safe), Ok(()));
        assert!(image.set_cc(CcTarget::Panel(0), cc, 82));
        assert_eq!(check_controls(&image, &base, &safe), Err(EditBlock::Waiting));
    }

    #[test]
    fn preview_checks_only_levels_it_would_reduce() {
        use ps3300_core::{cc::mixer, hardware::CcTarget};
        use ps3300_midi::sysex::ProgramImage;
        let mut base = HardwarePatch::default();
        let cc = mixer::CH_VOLUME[0];
        base.set(CcTarget::Mixer, cc, 64);
        let mut image = ProgramImage::from_patch(&base);
        assert_eq!(preview_level_block(&image, &base, [false; 3]), None);
        assert!(image.set_ten_bit(CcTarget::Mixer, cc, 517));
        assert_eq!(preview_level_block(&image, &base, [false; 3]), Some(0));
        assert_eq!(preview_level_block(&image, &base, [true, false, false]), None);
        assert!(image.set_cc(CcTarget::Mixer, cc, 64));
        assert_eq!(preview_level_block(&image, &base, [false; 3]), None);
    }

    #[test]
    fn alternate_dial_skips_fine_and_unsettled_controls() {
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex::ProgramImage;
        let target = CcTarget::Panel(0);
        let mut base = HardwarePatch::default();
        for (cc, _) in DIALS {
            base.set(target, cc, 64);
        }
        let mut image = ProgramImage::from_patch(&base);
        assert!(image.set_ten_bit(target, pn::DLPF_CUTOFF, 517));
        assert!(image.set_cc(target, pn::EM_ATTACK, 80));
        assert_eq!(alternate_dial(&image, &base, 0), Some(2));
        for (cc, _) in DIALS {
            assert!(image.set_ten_bit(target, cc, 517));
        }
        assert_eq!(alternate_dial(&image, &base, 0), None);
    }

    #[test]
    fn linger_only_extends_release_from_the_original() {
        let mut base = HardwarePatch::default();
        base.panels[0][pn::EM_RELEASE as usize] = 64;
        let f = Finder::default();
        let d = Direction::parse("Let the note linger after I lift my finger.").unwrap();
        assert_eq!(d, Direction::Linger);
        assert_eq!(Direction::parse("don't linger"), None);
        for (n, release) in [76, 88, 112].into_iter().enumerate() {
            let mut expected = base.clone();
            expected.panels[0][pn::EM_RELEASE as usize] = release;
            assert_eq!(f.variation(d, &base, n), expected);
        }
    }

    /// No idea moves what the player keeps in the Keep window.
    #[test]
    fn an_idea_leaves_what_the_player_keeps() {
        use ps3300_core::keep::Pin;
        let base = HardwarePatch::default();
        let free = Finder { protect: [false; 3], ..Default::default() };
        let kept = Finder { protect: [false; 3], pins: vec![Pin::Attack(0), Pin::Panel(1)], ..Default::default() };
        for n in 0..3 {
            let (all, some) = (free.variation(Direction::Quack, &base, n), kept.variation(Direction::Quack, &base, n));
            for cc in [pn::EM_ATTACK, pn::EM_DECAY, pn::DLPF_EXPAND] {
                assert_ne!(all.panels[0][cc as usize], base.panels[0][cc as usize], "the idea moves it");
                assert_eq!(some.panels[0][cc as usize], base.panels[0][cc as usize]);
            }
            assert_eq!(some.panels[1], base.panels[1]);
            assert_eq!((some.panels[0][pn::DLPF_CUTOFF as usize], &some.panels[2]), (112, &all.panels[2]), "the rest of the idea stands");
        }
    }

    #[test]
    fn no_guess_for_ambiguous_or_negative_requests() {
        assert_eq!(
            Direction::parse("Make it sound like a duck quacking!"),
            Some(Direction::Quack)
        );
        assert_eq!(Direction::parse("warm pad"), Some(Direction::Soft));
        for word in [
            "not a duck",
            "no shimmer",
            "warm shimmer",
            "quack without attack",
            "a recording",
        ] {
            assert_eq!(Direction::parse(word), None);
        }
    }
    #[test]
    fn local_wav_copy_keeps_only_the_reviewed_static_patch() {
        let mut f = Finder::default();
        f.reference.path = "/private/family-recording.wav".into();
        let d = Direction::Sample([50, 63, 79, 82]);
        let draft = f.draft(d, &HardwarePatch::default());
        let copy = f.static_copy(d, &draft);
        assert_eq!(copy.name, "WAV tone Fitted");
        assert!(!copy.to_json().contains("family-recording"));
        assert!(copy.to_hardware().same_sound(&draft));
        assert!(copy.verified_against.is_none() && copy.program_slot.is_none() && copy.trajectory.is_none());
        f.copy_name = "  Rain Drop  ".into();
        assert_eq!(f.static_copy(d, &draft).name, "Rain Drop");
    }

    #[test]
    fn bloom_rehearses_the_selected_envelopes_and_restores_the_original() {
        assert_eq!(Direction::parse("a blooming pad"), Some(Direction::Bloom));
        assert_eq!(Direction::parse("pluck to swell"), Some(Direction::Bloom));
        assert_eq!(Direction::parse("no bloom"), None);
        assert_eq!(Direction::parse("warm bloom"), None);
        let live = HardwarePatch::default();
        for mask in 1..8u8 {
            let enabled = std::array::from_fn(|i| mask & (1 << i) != 0);
            for pick in 0..3 {
                let f = Finder { pick, protect: enabled.map(|v| !v), ..Default::default() };
                let draft = f.draft(Direction::Bloom, &live);
                let file = discovery::hear(&live, &draft, enabled, "Bloom").unwrap();
                assert!(file.program_slot.is_none());
                let plan = file.trajectory.unwrap();
                let resolved = plan.resolve(&file.patch).unwrap();
                let mid = resolved.sample(0.4).to_hardware(live.metadata.clone());
                let mut last = 0;
                for (i, on) in enabled.into_iter().enumerate() {
                    let events = plan.audition_notes.iter().filter(|n| n.panel == Some(i as u8 + 1)).count();
                    if !on {
                        assert_eq!(events, 0);
                        assert_eq!(mid.panels[i], live.panels[i]);
                        continue;
                    }
                    assert_eq!(events, 2);
                    assert_eq!(mid.panels[i], draft.panels[i]);
                    let attack = mid.panels[i][pn::EM_ATTACK as usize];
                    assert!(attack > last);
                    assert_eq!(mid.panels[i][pn::EM_SUSTAIN as usize] == 0, last == 0);
                    last = attack;
                }
                assert_eq!(resolved.sample(1.).to_hardware(live.metadata.clone()), live);
            }
        }
    }

    #[test]
    fn choir_uses_calibrated_vowels_and_restores_all_panel_combinations() {
        assert_eq!(Direction::parse("a choral pad"), Some(Direction::Choir));
        assert_eq!(Direction::parse("not a choir"), None);
        let mut live = HardwarePatch::default();
        live.panels[0][pn::DLPF_PEAK as usize] = 116;
        for mask in 1..8u8 {
            let enabled = std::array::from_fn(|i| mask & (1 << i) != 0);
            for pick in 0..3 {
                let f = Finder { pick, protect: enabled.map(|v| !v), ..Default::default() };
                let draft = f.draft(Direction::Choir, &live);
                let file = discovery::hear(&live, &draft, enabled, "Choir").unwrap();
                let plan = file.trajectory.unwrap();
                let resolved = plan.resolve(&file.patch).unwrap();
                let mid = resolved.sample(0.4).to_hardware(live.metadata.clone());
                let mut last = 0;
                let mut seen = std::collections::HashSet::new();
                for (i, on) in enabled.into_iter().enumerate() {
                    assert_eq!(mid.panels[i], draft.panels[i]);
                    if !on { continue; }
                    let (label, targets) = choir_voice(pick, seen.len(), mask.count_ones() as usize);
                    assert!(seen.insert(label));
                    let row = draft.panels[i];
                    assert!(row[pn::EM_ATTACK as usize] > last);
                    last = row[pn::EM_ATTACK as usize];
                    assert_eq!(row[pn::DLPF_PEAK as usize], live.panels[i][pn::DLPF_PEAK as usize]);
                    for (b, cc) in [pn::RESO_1, pn::RESO_2, pn::RESO_3].into_iter().enumerate() {
                        let hz = curves::RESO[b].forward(f64::from(row[cc as usize]) / 127.).value;
                        assert!((hz / targets[b] - 1.).abs() < 0.04, "{label} band {b} at {hz}");
                    }
                }
                assert_eq!(resolved.sample(1.).to_hardware(live.metadata.clone()), live);
            }
        }
    }

    #[test]
    fn every_choice_preserves_protected_panels_and_mixer() {
        let orig = HardwarePatch::default();
        for mask in 0..8 {
            let mut f = Finder {
                protect: std::array::from_fn(|i| mask & (1 << i) != 0),
                ..Default::default()
            };
            for d in [
                Direction::Sample([46, 74, 91, 71]),
                Direction::Linger,
                Direction::Quack,
                Direction::Shimmer,
                Direction::Soft,
                Direction::Relay,
                Direction::Bloom,
                Direction::Choir,
                Direction::Dial,
            ] {
                for n in 0..3 {
                    f.pick = n;
                    let p = f.draft(d, &orig);
                    for (i, b) in f.protect.iter().enumerate() {
                        if *b {
                            assert_eq!(p.panels[i], orig.panels[i]);
                        }
                    }
                    assert_eq!(p.mixer, orig.mixer);
                    assert_eq!(p.virtual_cables, orig.virtual_cables);
                    if d == Direction::Dial {
                        assert!(p.diff(&orig).all(|(_, cc, _)| cc == DIALS[0].0));
                    }
                }
            }
        }
    }
    #[test]
    fn resume_only_after_one_owned_gesture_and_an_exact_return() {
        for case in 0..4 {
            let mut s = SynthEngineState::default();
            let mut r = capture(&s);
            r.audition = Some("Listen".into());
            s.push_undo(
                if case == 1 {
                    "other"
                } else {
                    "Trajectory: Listen"
                },
                s.live_patch.clone(),
            );
            if case == 2 {
                s.push_undo("Trajectory: Listen", s.live_patch.clone());
            }
            if case == 3 {
                s.live_patch.panels[1][39] ^= 1;
            }
            assert_eq!(r.resume(&s), case == 0);
            if case == 0 {
                assert!(r.resume(&s));
            }
        }
    }
    #[test]
    fn one_edit_returns_exactly_and_intervening_undo_invalidates() {
        let mut s = SynthEngineState::default();
        let mut r = capture(&s);
        let next = Finder::default().draft(Direction::Quack, &r.base);
        let orig = r.base.clone();
        r.commit(&mut s, &next).unwrap();
        assert_eq!(s.live_patch, next);
        r.commit(&mut s, &orig).unwrap();
        assert_eq!(s.live_patch, orig);
        r.commit(&mut s, &next).unwrap();
        s.edit("player", |p| p.panels[2][pn::EM_ATTACK as usize] ^= 1);
        s.undo();
        assert_eq!(s.live_patch, next);
        assert!(r.commit(&mut s, &orig).is_err());
        assert_eq!(s.live_patch, next);
    }
    #[test]
    fn a_knob_turn_with_find_closed_changes_what_the_next_undo_or_redo_will_restore() {
        for undo_first in [false, true] {
            let mut s = SynthEngineState::default();
            let mut r = capture(&s);
            let choice = Finder::default().variation(Direction::Bloom, &r.base, 2);
            r.commit(&mut s, &choice).unwrap();
            let kept = KeptChoice::new(r, "Afterglow");
            if undo_first {
                s.undo();
            }
            // A hardware CC arrives without pushing a history entry.
            s.live_patch.panels[0][pn::EM_ATTACK as usize] ^= 1;
            if undo_first {
                s.redo();
            } else {
                s.undo();
            }
            assert_eq!(kept.in_editor(&s, 0, 0), None, "Undo first: {undo_first}");
        }
    }

    #[test]
    fn kept_choice_follows_only_its_own_undo_and_redo() {
        let mut s = SynthEngineState::default();
        let mut r = capture(&s);
        let choice = Finder::default().variation(Direction::Bloom, &r.base, 2);
        r.commit(&mut s, &choice).unwrap();
        let kept = KeptChoice::new(r, "Afterglow");
        assert_eq!(kept.in_editor(&s, 0, 0), Some(InEditor::Choice));
        assert_eq!(kept.in_editor(&s, 1, 0), None);
        assert_eq!(kept.in_editor(&s, 0, 1), None);
        s.live_patch.panels[0][pn::EM_ATTACK as usize] ^= 1;
        assert_eq!(kept.in_editor(&s, 0, 0), None);
        s.live_patch = choice.clone();
        s.undo();
        assert_eq!(kept.in_editor(&s, 0, 0), Some(InEditor::Original));
        s.redo();
        assert_eq!(kept.in_editor(&s, 0, 0), Some(InEditor::Choice));
        s.undo();
        s.edit("Find a Sound", |p| *p = choice);
        assert_eq!(kept.in_editor(&s, 0, 0), None, "a new edit with identical values is not Redo");
        s.undo();
        assert_eq!(kept.in_editor(&s, 0, 0), None);
    }

    #[test]
    fn live_variations_share_one_original_and_one_undo() {
        let mut s = SynthEngineState::default();
        s.edit("earlier", |p| p.panels[2][pn::EM_ATTACK as usize] ^= 1);
        let mut r = capture(&s);
        let f = Finder::default();
        let base = r.base.clone();
        for pick in [1, 0, 2, 1] {
            let patch = f.variation(Direction::Bloom, &base, pick);
            r.commit(&mut s, &patch).unwrap();
            assert_eq!(s.live_patch, patch);
            assert!(r.applied && r.matches(&s));
            assert_eq!(s.history.recent_labels(3), ["Find a Sound", "earlier"]);
        }
        let last = s.live_patch.clone();
        r.commit(&mut s, &base).unwrap();
        assert_eq!(s.live_patch, base);
        assert_eq!(s.history.recent_labels(3), ["earlier"]);
        s.redo();
        assert_eq!(s.live_patch, last);
        assert!(!r.matches(&s));
    }

    #[test]
    fn a_variation_returning_one_control_to_base_waits_for_that_send() {
        use ps3300_midi::sysex::ProgramImage;
        let mut s = SynthEngineState::default();
        let mut review = capture(&s);
        let mut first = review.base.clone();
        first.panels[0][pn::EM_ATTACK as usize] ^= 1;
        first.panels[0][pn::EM_RELEASE as usize] ^= 1;
        review.commit(&mut s, &first).unwrap();
        let old = ProgramImage::from_patch(&first);
        assert!(review.settled(&old));
        let mut second = first.clone();
        second.panels[0][pn::EM_ATTACK as usize] = review.base.panels[0][pn::EM_ATTACK as usize];
        review.commit(&mut s, &second).unwrap();
        assert!(!review.settled(&old), "the attack is still in flight");
        assert!(review.settled(&ProgramImage::from_patch(&second)));
        s.edit("player", |p| p.panels[2][pn::EM_RELEASE as usize] ^= 1);
        let changed = s.live_patch.clone();
        assert!(review.commit(&mut s, &first).is_err());
        assert_eq!(s.live_patch, changed);
    }

    #[test]
    fn limiter_and_manual_edits_refuse_without_undo() {
        let mut s = SynthEngineState::default();
        let mut r = capture(&s);
        let next = Finder::default().draft(Direction::Soft, &r.base);
        s.limiter.speaker_saver = false;
        assert!(r.commit(&mut s, &next).is_err());
        s.limiter.speaker_saver = true;
        s.live_patch.panels[0][39] ^= 1;
        assert!(r.commit(&mut s, &next).is_err());
        assert!(!s.history.can_undo());
    }
}

#[test]
fn learn_cutoff_starts_a_comparison_without_unlocking_a_panel() {
    for mask in 0..8 {
        let protect = std::array::from_fn(|i| mask & (1 << i) != 0);
        let mut f = Finder { protect, precision: true, index: 3, low: 120, high: 121, ..Default::default() };
        f.select_goal(Goal::Dial);
        assert!(f.precision);
        assert_eq!((f.index, f.low, f.high), (3, 120, 121));
        f.select_goal(Goal::LearnCutoff);
        assert!(f.dial && !f.precision && f.review.is_none());
        assert_eq!((DIALS[f.index].0, f.low, f.high), (pn::DLPF_CUTOFF, 36, 84));
        let first = protect.iter().position(|locked| !locked);
        assert_eq!(f.protect, std::array::from_fn(|i| Some(i) != first));
    }
}

#[test]
fn guided_entry_keeps_the_reference_and_restores_panel_protection() {
    let mut f = Finder {
        protect: [false; 3],
        ..Default::default()
    };
    f.reference.path = "voice.wav".into();
    for goal in [
        Goal::Timing,
        Goal::Survey,
        Goal::Dial,
        Goal::Recording,
        Goal::Describe,
    ] {
        f.pick = 2;
        f.select_goal(goal);
        assert_eq!(f.pick, 1);
        assert_eq!(f.dashboard, matches!(goal, Goal::Timing | Goal::Survey));
        assert_eq!(f.inspect, goal == Goal::Survey);
        assert_eq!(f.dial, goal == Goal::Dial);
        assert_eq!(f.reference.enabled, goal == Goal::Recording);
        assert_eq!(f.reference.path, "voice.wav");
        assert_eq!(f.protect, [false, true, true]);
        assert!(f.review.is_none());
    }
}

#[test]
fn moving_from_learn_to_create_keeps_a_solo_panel_without_unlocking_others() {
    for mask in 0..8 {
        let protect = std::array::from_fn(|i| mask & (1 << i) != 0);
        let mut f = Finder {
            protect,
            ..Default::default()
        };
        f.select_goal(Goal::Describe);
        assert_eq!(
            f.protect.iter().filter(|v| !**v).count(),
            usize::from(mask != 7)
        );
        assert!(
            protect
                .iter()
                .zip(f.protect)
                .all(|(prior, now)| !*prior || now)
        );
    }
}
