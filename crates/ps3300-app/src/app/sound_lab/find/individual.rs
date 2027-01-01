//! Silent inspection of independent, paired hardware surveys.
mod gridfall;
mod resonator;
mod sonar;
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Key {
    hz: f32,
    cents: f32,
    h2: f32,
    level: f32,
    attack: Option<f32>,
    release: Option<f32>,
    spread: f32,
    delta: Option<f32>,
}
#[derive(Deserialize)]
struct Panel {
    keys: Vec<Key>,
    reference: u8,
    bands: [[f32; 2]; 9],
    repeat: [[f32; 2]; 9],
    #[serde(default)]
    r2_intensity_cc: [Option<u8>; 2],
    decay: [Option<f32>; 3],
    decay_repeat: [Option<f32>; 3],
    sources: [String; 2],
}
#[derive(Deserialize)]
struct Thermal {
    low: f32,
    high: f32,
    count: usize,
    cents_per_c: [f32; 3],
}
#[derive(Deserialize)]
pub(super) struct Profile {
    version: u8,
    panels: [Panel; 3],
    warmup: Vec<Vec<[f32; 4]>>,
    temperature: Option<Thermal>,
}
/// The pages of My measurements, and what each one shows.
pub(super) const TABS: [(&str, &str); 6] = [
    ("Oscillators", "How far every key of each panel is from its exact pitch."),
    ("Envelopes", "How fast every key of each panel rises and fades."),
    ("Resonators", "Where each resonator sits, and how much louder it makes the sound there."),
    ("Heat", "How far the pitch of each panel moved while the synth warmed up."),
    ("Twin Moon", "Find one pitch where the three panels beat against each other at three speeds."),
    ("Gridfall", "Move one panel an octave until you can hear three separate layers in a chord."),
];

impl Profile {
    fn load(path: Option<&std::path::Path>) -> Result<Self, String> {
        Self::read(path.ok_or("No app data folder available.")?)
    }

    fn read(path: &std::path::Path) -> Result<Self, String> {
        use std::io::Read;
        const LIMIT: u64 = 256 * 1024;
        let meta = path.symlink_metadata().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "No paired survey. Use Full keyboard to measure the panels and import the paired report.".to_owned(),
            _ => "Cannot inspect unit-survey.json. Check access to the app data folder.".to_owned(),
        })?;
        if !meta.is_file() || meta.len() > LIMIT {
            return Err("Use a regular unit-survey.json file up to 256 KiB.".into());
        }
        let mut bytes = vec![];
        std::fs::File::open(path)
            .and_then(|file| file.take(LIMIT + 1).read_to_end(&mut bytes))
            .map_err(|_| "Cannot read unit-survey.json. Check file permissions.")?;
        if bytes.len() as u64 > LIMIT {
            return Err("The paired report exceeds 256 KiB.".into());
        }
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        let data: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("Check the paired report format near line {}.", e.line()))?;
        if data.version != 1 {
            return Err(format!(
                "Unsupported survey version {}. Import a version 1 report.",
                data.version
            ));
        }
        let mut hashes = std::collections::HashSet::new();
        for (unit, p) in UNITS.iter().zip(&data.panels) {
            if p.keys.len() != 49 || !matches!(p.reference, 48 | 72) {
                return Err(format!(
                    "{unit} requires 49 keys and a reference key of 48 or 72."
                ));
            }
            for h in &p.sources {
                if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("{unit} has an invalid recording identifier."));
                }
                if !hashes.insert(h.to_ascii_lowercase()) {
                    return Err(format!(
                        "{unit} reuses a recording. Supply six independent takes."
                    ));
                }
            }
            if p.bands
                .iter()
                .chain(&p.repeat)
                .flatten()
                .any(|x| !x.is_finite())
                || p.decay
                    .iter()
                    .chain(&p.decay_repeat)
                    .flatten()
                    .any(|x| !x.is_finite() || *x < 0.)
            {
                return Err(format!(
                    "{unit} has invalid resonator or decay measurements."
                ));
            }
            for (i, k) in p.keys.iter().enumerate() {
                let note = 48. + i as f32 + 48. - p.reference as f32;
                let hz = 440. * 2f32.powf((note - 69. + k.cents / 100.) / 12.);
                if k.cents.abs() > 150.
                    || (k.hz - hz).abs() > 0.3
                    || !(-120. ..=0.).contains(&k.level)
                    || !k.spread.is_finite()
                    || k.spread < 0.
                    || !k.h2.is_finite()
                    || k.delta.is_some_and(|x| !x.is_finite())
                    || [k.attack, k.release]
                        .into_iter()
                        .flatten()
                        .any(|x| !x.is_finite() || x < 0.)
                {
                    return Err(format!(
                        "{unit} MIDI {} has inconsistent pitch, level or envelope data.",
                        i + 48
                    ));
                }
            }
        }
        Ok(data)
    }
}
#[derive(Default)]
pub(super) struct Individual {
    path: Option<std::path::PathBuf>,
    data: Option<Result<Profile, String>>,
    sonar: Option<sonar::Comparison>,
    gridfall: gridfall::Comparison,
    folder_error: Option<String>,
    route: Option<u64>,
    tab: usize,
    key: usize,
    band: usize,
    r2_position: resonator::Position,
    session: usize,
    elapsed: f32,
}
fn ms(v: Option<f32>) -> String {
    v.map_or_else(|| "-".into(), |m| format!("{m:.0}"))
}
// History is optional. Reject a bad session independently of the keyboard
// survey. Both the slider and interpolation require ordered bounds.
fn valid_session(rows: &[[f32; 4]]) -> bool {
    rows.len() >= 2
        && rows
            .iter()
            .all(|r| (0. ..=1440.).contains(&r[0]) && r[1..].iter().all(|x| x.abs() < 200.))
        && rows.windows(2).all(|w| w[0][0] < w[1][0])
}

impl Thermal {
    fn valid(&self) -> bool {
        self.count >= 5
            && self.low.is_finite()
            && self.high.is_finite()
            && (self.high - self.low).is_finite()
            && self.high - self.low >= 3.
            && self.cents_per_c.iter().all(|v| v.is_finite())
    }
}

fn interpolate(rows: &[[f32; 4]], at: f32) -> [f32; 3] {
    let b = rows.partition_point(|r| r[0] < at).min(rows.len() - 1);
    let a = b.saturating_sub(1);
    let frac = ((at - rows[a][0]) / (rows[b][0] - rows[a][0]).max(0.001)).clamp(0., 1.);
    std::array::from_fn(|i| {
        rows[a][1 + i] + frac * (rows[b][1 + i] - rows[a][1 + i]) - rows[0][1 + i]
    })
}
impl Individual {
    pub(super) fn at(data_dir: Option<&std::path::Path>) -> Self {
        Self { path: data_dir.map(|d| d.join("unit-survey.json")), ..Default::default() }
    }

    fn read_report(&self) -> Result<Profile, String> {
        Profile::load(self.path.as_deref())
    }

    pub(super) fn reload(&mut self) {
        // Even on the same USB route the file could describe a different unit.
        self.route = None;
        self.session = 0;
        self.elapsed = 0.;
        self.sonar = None;
        self.gridfall = gridfall::Comparison::default();
        self.folder_error = None;
        let report = self.read_report();
        if let Err(why) = &report {
            tracing::warn!("Survey reload failed. {why}");
        }
        self.data = Some(report);
    }

    pub fn show(&mut self, ui: &mut Ui, live: &HardwarePatch) {
        let mut reveal = false;
        ui.horizontal_wrapped(|ui| {
            let compact = ui.available_width() < 414.;
            ui.spacing_mut().item_spacing.x = if compact { 2. } else { 4. };
            ui.spacing_mut().button_padding.x = if compact { 3. } else { 6. };
            for (i, (name, what)) in TABS.into_iter().enumerate() {
                reveal |= ui.selectable_value(&mut self.tab, i, name).on_hover_text(what).clicked();
            }
        });
        let data = match self.data.get_or_insert_with(|| Profile::load(self.path.as_deref())) {
            Ok(data) => data,
            Err(reason) => {
                ui.label(reason.as_str());
                ui.label(
                    "Standard sounds remain available. After replacing the report, choose Reload.",
                );
                return;
            }
        };
        if matches!(self.tab, 4 | 5) {
            let card = ui.scope(|ui| {
                if self.tab == 4 {
                    self.sonar
                        .get_or_insert_with(|| sonar::Comparison::new(data))
                        .show(ui, live);
                } else {
                    self.gridfall.show(ui, data, live);
                }
            });
            if reveal {
                card.response.scroll_to_me(None);
            }
            return;
        }
        // Twin Moon and Gridfall have theirs on their own pages.
        ui.label(TABS[self.tab.min(3)].1);
        let colors = PANEL_COLORS;
        if self.tab < 2 {
            ui.small("147 measured notes · two passes per key");
            ui.horizontal(|ui| {
                ui.label("Key");
                ui.add(egui::Slider::new(&mut self.key, 0..=48).show_value(false));
                let k = self.key + 48;
                ui.strong(format!(
                    "{}{} · MIDI {k}",
                    [
                        "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B"
                    ][k % 12],
                    k / 12 - 1
                ));
            });
            let (rect, hit) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 92.),
                egui::Sense::click_and_drag(),
            );
            let w = rect.width() / 49.;
            if let Some(pos) = hit.interact_pointer_pos() {
                self.key = (((pos.x - rect.left()) / w) as usize).min(48);
            }
            let draw = ui.painter_at(rect);
            draw.rect_filled(rect, 2., egui::Color32::from_gray(16));
            let x = rect.left() + w * (self.key as f32 + 0.5);
            draw.vline(x, rect.y_range(), (w, egui::Color32::from_gray(75)));
            for (i, p) in data.panels.iter().enumerate() {
                let y = rect.top() + 15. + 30. * i as f32;
                draw.hline(rect.x_range(), y, (1., egui::Color32::DARK_GRAY));
                for (j, k) in p.keys.iter().enumerate() {
                    let Some(v) = (if self.tab == 0 {
                        Some(k.cents * 0.4)
                    } else {
                        k.attack.map(|x| x * 0.14)
                    }) else {
                        continue;
                    };
                    let x = rect.left() + (j as f32 + 0.5) * w;
                    draw.line_segment(
                        [egui::pos2(x, y), egui::pos2(x, y - v.clamp(-14., 14.))],
                        (w * 0.7, colors[i]),
                    );
                }
                let k = &p.keys[self.key];
                ui.horizontal(|ui| {
                    ui.colored_label(colors[i], UNITS[i]);
                    if self.tab == 0 {
                        ui.monospace(format!(
                            "{:7.2} Hz  {:+5.1} ¢   H2 {:+.1} dB",
                            k.hz, k.cents, k.h2
                        ));
                    } else {
                        ui.monospace(format!(
                            "Rise {}  Release {} ms  {:.1} dBFS",
                            ms(k.attack),
                            ms(k.release),
                            k.level
                        ));
                    }
                });
                if self.tab == 0 {
                    ui.small(format!(
                        "Repeat difference {:.2} ¢ · change from earlier map {}",
                        k.spread,
                        k.delta
                            .map_or_else(|| "unknown".into(), |x| format!("{x:+.1} ¢"))
                    ));
                } else {
                    ui.small(format!(
                        "Decay to −20 dB at key {} · {} / {} / {} ms",
                        p.reference,
                        ms(p.decay[0]),
                        ms(p.decay[1]),
                        ms(p.decay[2])
                    ))
                    .on_hover_text(format!(
                        "Second pass · {} / {} / {} ms",
                        ms(p.decay_repeat[0]),
                        ms(p.decay_repeat[1]),
                        ms(p.decay_repeat[2])
                    ));
                }
            }
            ui.small(if self.tab==0{"Bars show cents from equal temperament, including tuning. H2 is the second harmonic relative to the fundamental at the synth output."}else{"Bars show rise from 10% to 90%. Release ends at −20 dB. Decay tests use zero sustain and settings 20%, 40% and 55%. A dash means no crossing."});
        } else if self.tab == 2 {
            ui.horizontal(|ui| {
                for i in 0..3 {
                    ui.selectable_value(&mut self.band, i, format!("Resonator {}", i + 1));
                }
            });
            ui.small(
                "Strongest sampled harmonic near the predicted band · change from resonators off",
            );
            ui.monospace("          46%          60%          74%");
            for (i, p) in data.panels.iter().enumerate() {
                ui.colored_label(colors[i], format!("{} · key {}", UNITS[i], p.reference));
                for (name, bands) in [("A", p.bands), ("B", p.repeat)] {
                    let mut row = name.to_string();
                    for [hz, db] in &bands[self.band * 3..self.band * 3 + 3] {
                        row.push_str(&format!("  {hz:4.0} {db:+.1}"));
                    }
                    ui.monospace(row);
                }
            }
            ui.small("Two passes · Hz and dB. These are harmonic samples, not exact center frequencies. LEFT used less boost to retain its fine Peak setting.");
        } else {
            ui.horizontal_wrapped(|ui| {
                for i in 0..data.warmup.len() {
                    ui.selectable_value(&mut self.session, i, format!("Warm-up {}", i + 1));
                }
            });
            if let Some(rows) = data.warmup.get(self.session).filter(|r| valid_session(r)) {
                let low = rows[0][0];
                let high = rows.last().unwrap()[0];
                self.elapsed = self.elapsed.clamp(low, high);
                ui.add(egui::Slider::new(&mut self.elapsed, low..=high).text("minutes on"));
                ui.small(format!(
                    "{} historical checks · interpolated change since minute {low:.0}",
                    rows.len()
                ));
                for (i, c) in interpolate(rows, self.elapsed).iter().enumerate() {
                    ui.colored_label(colors[i], format!("{}   {c:+.2} cents", UNITS[i]));
                }
            } else if data.warmup.is_empty() {
                ui.label(
                    "No warm-up history. Add two or more timed pitch checks from the same session.",
                );
            } else {
                ui.label("Cannot plot this warm-up. Check the pitch readings and use increasing, distinct minutes from 0 to 1440.");
            }
            ui.separator();
            if let Some(t) = data.temperature.as_ref().filter(|t| t.valid()) {
                ui.label(format!(
                    "{} readings · {:.1} to {:.1} °C",
                    t.count, t.low, t.high
                ));
                for (i, c) in t.cents_per_c.iter().enumerate() {
                    ui.colored_label(colors[i], format!("{}   {c:+.2} cents/°C", UNITS[i]));
                }
            } else {
                ui.label(if data.temperature.is_some() {
                    "Temperature series failed validation"
                } else {
                    "No measured temperature series"
                });
                ui.label("Elapsed time cannot tell us the temperature. Import at least five matched thermometer and pitch readings spanning 3 °C. Use Tuning & drift for live checks.");
            }
        }
    }
}
#[test]
fn historical_interpolation_is_relative_to_the_first_check() {
    let rows = [[3., 5., 6., 7.], [13., 10., 12., 5.]];
    assert_eq!(interpolate(&rows, 8.), [2.5, 3., -1.]);
    assert_eq!(interpolate(&rows, 50.), [5., 6., -2.]);
}

// Opt in for this connection only. Survey files do not identify the unit by serial.
impl Individual {
    #[cfg(test)]
    pub(super) fn with_motion_survey() -> Self {
        Self { data: Some(Ok(motion_profile())), ..Default::default() }
    }

    #[cfg(test)]
    pub(super) fn from_test_path(path: &std::path::Path) -> Self {
        Self { data: Some(Profile::read(path)), path: Some(path.to_owned()), ..Default::default() }
    }

    #[cfg(test)]
    pub(super) fn test_folder_error(&mut self, why: &str) {
        self.folder_error = Some(why.into());
    }

    pub(super) fn issue(&self) -> Option<&str> {
        self.data.as_ref()?.as_ref().err().map(String::as_str)
    }

    /// Recheck the survey without leaving the loaded WAV. Returning true
    /// discards both the static review and its cached three-panel plan.
    pub(super) fn wav_choice(&mut self, ui: &mut Ui, route: u64, motion: bool) -> bool {
        let changed = ui.horizontal_wrapped(|ui| {
            let changed = self.choose(ui, route);
            if self.issue().is_some() {
                let mut off = false;
                ui.add_enabled(false, egui::Checkbox::new(&mut off, "Use my synth"));
                if ui.button("Open folder")
                    .on_hover_text("Show where the app looks for unit-survey.json")
                    .clicked()
                {
                    let result = self.path.as_deref().and_then(std::path::Path::parent)
                        .ok_or_else(|| "No app data folder available.".to_owned())
                        .and_then(crate::app::recorder::show_folder);
                    if let Err(why) = &result {
                        tracing::warn!("Could not show the survey folder. {why}");
                    }
                    self.folder_error = result.err();
                }
            }
            if ui.button("Reload survey")
                .on_hover_text("Read unit-survey.json again. Keeps the WAV and turns off Use my synth.")
                .clicked()
            {
                self.reload();
                return true;
            }
            changed
        }).inner;
        if let Some(reason) = self.issue() {
            ui.colored_label(WARN_ORANGE, reason);
            ui.label(if motion {
                "For B, put a valid unit-survey.json in this folder and reload. Back up any existing report first."
            } else {
                "Back up any existing report. Put a valid unit-survey.json in this folder and reload to use your measurements."
            });
            if let Some(why) = &self.folder_error {
                home_short::label(ui, Some(WARN_ORANGE), why);
            }
        } else if self.route.is_none() {
            ui.label(if motion {
                "For B, select Use my synth only if you measured this PS-3300."
            } else {
                "For the steady tone, select Use my synth only if you measured this PS-3300."
            });
        }
        changed
    }

    pub(super) fn choose(&mut self, ui: &mut Ui, route: u64) -> bool {
        if self.route != Some(route) {
            self.route = None;
        }
        if self.data.get_or_insert_with(|| Profile::load(self.path.as_deref())).is_err() {
            return false;
        }
        let mut use_it = self.route.is_some();
        let changed=ui.checkbox(&mut use_it,"Use my synth")
            .on_hover_text("Use this instrument’s paired survey for resonators and short decays. Only select this if you measured the connected PS-3300.").changed();
        self.route = use_it.then_some(route);
        changed
    }
    pub(super) fn selected(&self) -> Option<&Profile> {
        self.route?;
        self.data.as_ref()?.as_ref().ok()
    }
}
impl Profile {
    // Invert repeatable harmonic landmarks, not a continuous filter sweep.
    pub(super) fn motion_band(&self, i: usize, b: usize, x: f64) -> f64 {
        let p = &self.panels[i];
        let Some(key) = p.keys.get(usize::from(p.reference - 48)) else {
            return x;
        };
        self.calibrate(i, b, x, Some(f64::from(key.hz)))
    }
    fn band(&self, i: usize, b: usize, x: f64) -> f64 {
        self.calibrate(i, b, x, None)
    }
    fn calibrate(&self, i: usize, b: usize, x: f64, spacing: Option<f64>) -> f64 {
        let p = &self.panels[i];
        let at = |j: usize| {
            let [hz, db] = p.bands[3 * b + j];
            let [other, gain] = p.repeat[3 * b + j];
            if !(100.0..=8000.).contains(&hz)
                || !(100.0..=8000.).contains(&other)
                || db.min(gain) < 1.
                || (db - gain).abs() > 1.
                || hz.max(other) > hz.min(other) * 1.04
            {
                return None;
            }
            let raw = [0.46, 0.60, 0.74][j];
            let observed = f64::from(hz.midpoint(other));
            let ideal = if let Some(step) = spacing {
                // The survey picked a harmonic, not the exact filter centre.
                // Only fit the residual outside half a harmonic on either side.
                let centre = ps3300_core::voice_match::resonator_hz(b, raw);
                let nearest = centre.clamp(observed - step * 0.5, observed + step * 0.5);
                raw + (nearest / centre).log10() / (2.2044 - 2. * 0.029968 * raw)
            } else {
                curves::RESO[b].inverse(observed).knob
            };
            ((ideal - raw).abs() <= 0.05).then_some((ideal, raw))
        };
        for j in 0..2 {
            if let (Some((lo, a)), Some((hi, c))) = (at(j), at(j + 1))
                && hi > lo
                && (lo..=hi).contains(&x)
            {
                let y = a + (x - lo) * (c - a) / (hi - lo);
                if spacing.is_some() {
                    // Avoid steps as motion enters or leaves a measured interval.
                    let lower = if j == 0 || at(0).is_none() {
                        x - lo
                    } else {
                        1.
                    };
                    let upper = if j == 1 || at(2).is_none() {
                        hi - x
                    } else {
                        1.
                    };
                    let fade = (lower.min(upper) * 127. / 4.).clamp(0., 1.);
                    return x + fade * (y - x).clamp(-2. / 127., 2. / 127.);
                }
                return y.clamp(x - 3. / 127., x + 3. / 127.);
            }
        }
        x
    }
    fn decay(&self, i: usize, ms: f32) -> Option<u8> {
        let p = &self.panels[i];
        // An increasing average can hide a reversal in one pass.
        let checked_curve = |[a, b, c]: [Option<f32>; 3]| {
            let (a, b, c) = (a?, b?, c?);
            (10. <= a && a < b && b < c && c <= 2000.).then_some([a, b, c])
        };
        let first = checked_curve(p.decay)?;
        let second = checked_curve(p.decay_repeat)?;
        let mut t = [0.; 3];
        for (j, v) in t.iter_mut().enumerate() {
            let (a, b) = (first[j], second[j]);
            if a.max(b) > a.min(b) * 1.15 {
                return None;
            }
            *v = a.midpoint(b);
        }
        if !(t[0] < t[1] && t[1] < t[2] && (t[0]..=t[2]).contains(&ms)) {
            return None;
        }
        let j = usize::from(ms > t[1]);
        let x = [0.2, 0.4, 0.55];
        Some(((x[j] + (x[j + 1] - x[j]) * (ms - t[j]) / (t[j + 1] - t[j])) * 127.).round() as u8)
    }
    pub(super) fn shape(&self, i: usize, d: Direction, n: usize, row: &mut [u8]) {
        // The measured decay curve describes a fall to silence. Bloom's
        // sustained body and swell have a different envelope.
        let target = match d {
            Direction::Quack => Some([115., 145., 185.][n]),
            Direction::Bloom if row[pn::EM_SUSTAIN as usize] == 0 => Some([150., 200., 295.][n]),
            _ => None,
        };
        if let Some(ms) = target
            && let Some(v) = self.decay(i, ms)
        {
            let cc = &mut row[pn::EM_DECAY as usize];
            *cc = v.clamp(cc.saturating_sub(14), cc.saturating_add(14));
        }
        if matches!(
            d,
            Direction::Quack | Direction::Sample(_) | Direction::Shimmer
        ) {
            for (b, id) in [pn::RESO_1, pn::RESO_2, pn::RESO_3].into_iter().enumerate() {
                let cc = &mut row[id as usize];
                *cc = (self.band(i, b, f64::from(*cc) / 127.) * 127.).round() as u8;
            }
        }
    }
}
pub(super) const SURVEY_CENTS: f64 = 10.;

impl Profile {
    pub(super) fn reference_key(&self, i: usize) -> u8 {
        self.panels[i].reference
    }

    // At 5.5 kHz a 10-cent shift is ~32 Hz, inside the survey's
    // +/-0.28 fundamental window around each C3 harmonic.
    pub(super) fn reference_hz(&self, i: usize) -> Option<f64> {
        let p = &self.panels[i];
        p.keys.get(usize::from(p.reference - 48)).map(|k| f64::from(k.hz))
    }

    pub(super) fn pitch_difference(&self, i: usize, hz: f64) -> Option<f64> {
        self.reference_hz(i)
            .map(|measured| 1200. * (hz / measured).log2())
            .filter(|cents| cents.is_finite())
    }
}

#[test]
fn paired_corrections_respect_protection_and_reject_bad_evidence() {
    let mut p = Profile {
        version: 1,
        temperature: None,
        warmup: vec![],
        panels: std::array::from_fn(|_| Panel {
            keys: vec![],
            reference: 48,
            bands: [[660., 3.]; 9],
            repeat: [[660., 3.]; 9],
            r2_intensity_cc: [None; 2],
            decay: [Some(110.), Some(170.), Some(350.)],
            decay_repeat: [Some(108.), Some(166.), Some(350.)],
            sources: Default::default(),
        }),
    };
    p.panels[0].bands[1] = [1200., 3.];
    p.panels[0].repeat[1] = [1200., 3.];
    assert!(p.band(0, 0, 0.55) > 0.55);
    // 1200 Hz is outside half a 131 Hz step from the solver's ~1440 Hz.
    assert!(p.calibrate(0, 0, 0.55, Some(131.)) > 0.55);
    // Survey harmonics close enough to the centre need no correction.
    p.panels[0].bands[1] = [1441., 3.];
    p.panels[0].repeat[1] = [1441., 3.];
    assert!((p.calibrate(0, 0, 0.55, Some(131.)) - 0.55).abs() < 1e-10);
    p.panels[0].bands[1] = [1200., 3.];
    p.panels[0].repeat[1] = [1200., 3.];
    for n in 0..=127 {
        let x = f64::from(n) / 127.;
        let y = p.calibrate(0, 0, x, Some(131.));
        assert!((y - x).abs() <= 2.01 / 127.);
    }
    assert_eq!(p.band(0, 0, 0.81), 0.81);
    p.panels[0].repeat[1] = [1399., 3.];
    assert_eq!(p.band(0, 0, 0.55), 0.55);
    assert_ne!(p.reference_key(0), 72);
    p.panels[1].decay_repeat[1] = Some(99.);
    assert_eq!(p.decay(1, 145.), None);
    let mut f = Finder {
        protect: [false, true, true],
        ..Default::default()
    };
    let mut home = HardwarePatch::default();
    home.panels[0][pn::DLPF_PEAK as usize] = 116;
    f.protect = [false; 3];
    let bloom = f.draft(Direction::Bloom, &home);
    f.protect = [false, true, true];
    let standard = f.draft(Direction::Quack, &home);
    let dial = f.draft(Direction::Dial, &home);
    f.individual.data = Some(Ok(p));
    f.individual.route = Some(1);
    let tuned = f.draft(Direction::Quack, &home);
    assert_eq!(f.standard_variation(Direction::Quack, &home, f.pick), standard);
    assert_ne!(
        standard.panels[0][pn::EM_DECAY as usize],
        tuned.panels[0][pn::EM_DECAY as usize]
    );
    assert_eq!(tuned.panels[0][pn::DLPF_PEAK as usize], 116);
    assert_eq!(tuned.panels[1..], home.panels[1..]);
    assert_eq!(dial, f.draft(Direction::Dial, &home));
    f.protect = [false; 3];
    let personal = f.draft(Direction::Bloom, &home);
    assert_eq!(personal.panels[1..], bloom.panels[1..]);
    let changes: Vec<_> = personal.diff(&bloom).collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, pn::EM_DECAY);
    f.protect = [true, false, false];
    // Center's paired readings disagree. Keep its standard pluck.
    let fallback = f.draft(Direction::Bloom, &home);
    assert_eq!(
        fallback.panels[1][pn::EM_DECAY as usize],
        bloom.panels[0][pn::EM_DECAY as usize]
    );
}

#[cfg(test)]
fn example_survey() -> serde_json::Value {
    use serde_json::json;
    let keys: Vec<_> = (48..=96)
        .map(|key| {
            json!({
                "hz":440. * 2f32.powf((key as f32 - 69.) / 12.),
                "cents":0., "h2":-2., "level":-15., "spread":0.2,
            })
        })
        .collect();
    let bands = [[660., 3.]; 9];
    let panels: Vec<_> = (0..3)
        .map(|i| {
            json!({
                "keys":keys, "reference":48, "bands":bands, "repeat":bands,
                "decay":[110.,170.,350.], "decay_repeat":[108.,166.,350.],
                "sources":[format!("{:064x}", 10 + 2*i), format!("{:064x}", 11 + 2*i)]
            })
        })
        .collect();
    json!({
        "version":1, "panels":panels,
        "warmup":[[[20.,1.,2.,3.],[2.,2.,4.,6.]], [[1.,1.,2.,3.],[5.,3.,4.,5.]]],
        "temperature":{"low":20., "high":21., "count":4, "cents_per_c":[1.,2.,3.]}
    })
}

#[cfg(test)]
pub(super) fn motion_profile() -> Profile {
    Profile::decode(&serde_json::to_vec(&motion_report()).unwrap()).unwrap()
}

#[cfg(test)]
pub(super) fn motion_report() -> serde_json::Value {
    let mut survey = example_survey();
    for panel in survey["panels"].as_array_mut().unwrap() {
        for pass in ["bands", "repeat"] {
            panel[pass][1] = serde_json::json!([1200., 3.]);
        }
    }
    survey
}

#[test]
fn motion_survey_stays_near_the_measured_fundamental() {
    let profile = motion_profile();
    let hz = f64::from(profile.panels[0].keys[0].hz);
    for cents in [-10.1_f64, -9.9, 0., 9.9, 10.1] {
        let delta = profile.pitch_difference(0, hz * 2f64.powf(cents / 1200.)).unwrap();
        assert!((delta - cents).abs() < 1e-6);
        assert_eq!(delta.abs() <= 10., cents.abs() <= 10.);
    }
}

/// Local read-only diagnostic. Use a saved status with raw CCs and a
/// matching edit-buffer reply. No session tuning or hardware connection.
#[test]
#[ignore = "requires private survey, status, readback and WAV files"]
fn review_local_survey_on_saved_keys() {
    use ps3300_midi::sysex::ProgramImage;
    let file = |key| std::path::PathBuf::from(std::env::var_os(key).expect(key));
    let read = |key| serde_json::from_slice::<serde_json::Value>(&std::fs::read(file(key)).unwrap()).unwrap();
    let status = read("PS3300_STATUS");
    let reply = read("PS3300_READBACK");
    assert!(reply["read"] == true && reply["route_generation"].is_u64());
    assert_eq!(status["route_generation"], reply["route_generation"]);
    let raw: HardwarePatch = serde_json::from_value(status["raw_ccs"].clone()).unwrap();
    let mut image = ProgramImage::from_patch(&raw);
    let mut restore = |target, row: &serde_json::Value| {
        for (cc, value) in row.as_object().unwrap() {
            let index = cc.parse().unwrap();
            let v = u16::try_from(value.as_u64().unwrap()).unwrap();
            assert!(v <= 1023 && image.set_ten_bit(target, index, v));
            assert!(image.holds(target, index, raw.get(target, index)));
        }
    };
    for i in 0..3 {
        restore(CcTarget::Panel(i), &reply["ten_bit"]["panels"][i as usize]);
    }
    restore(CcTarget::Mixer, &reply["ten_bit"]["mixer"]);
    let survey = Profile::read(&file("PS3300_SURVEY")).unwrap();
    let (goal, _, frames) = ps3300_audio::wav::reference_detail(&file("PS3300_REFERENCE")).unwrap();
    let fit = evolution::learn(&frames, goal);
    assert!(fit.ready());
    use ps3300_core::pot_law::InUse;
    let law = if std::env::var_os("PS3300_SURVEY_LAW").is_some() {
        let law = InUse::read(&file("PS3300_SURVEY_LAW"));
        assert!(law.table() && law.error().is_none());
        law
    } else { InUse::CURVE };
    let plan = pitch::Plan::archived(&image, law);
    eprintln!("Measured table for each panel {:?}", law.laws().map(|l| l != ps3300_core::pot_law::PotLaw::Curve));
    let comparison = fit.compare(&plan, &survey);
    for (i, unit) in UNITS.iter().enumerate() {
        eprintln!("{unit} MIDI {:?} · {}", plan.key(i), comparison.panel_label(i));
    }
    eprintln!("Playback check: {:?}", evolution::check_comparison(&raw, None, &plan));
    // Independently rebuild the silent review using copies of the saved
    // image. Preserve the other panels, COARSE and all temperament pots.
    use ps3300_core::codec::{Codec, ParamValue};
    for (i, unit) in UNITS.iter().enumerate() {
        let target = CcTarget::Panel(i as u8);
        let mut copy = image.clone();
        let scale = if survey.reference_key(i) == 48 { OctaveFootage::Ft4 } else { OctaveFootage::Ft16 };
        assert!(copy.set_cc(target, pn::SG_SCALE, scale.encode(Codec::Selector(4))));
        let at_scale = pitch::Plan::archived(&copy, law);
        eprintln!("{unit} {} alone · {}", scale.label(), fit.compare(&at_scale, &survey).panel_label(i));
        let best = (0..=127).filter_map(|cc| {
            assert!(copy.set_cc(target, pn::SG_FINE, cc));
            let candidate = pitch::Plan::archived(&copy, law);
            if candidate.key(i).ok()? != survey.reference_key(i) { return None; }
            let delta = survey.pitch_difference(i, candidate.hz(i)?)?;
            Some((delta, cc, candidate))
        }).min_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
        if let Some((delta, cc, candidate)) = best {
            eprintln!("{unit} FINE {cc} · {delta:+.2} cents · {}", fit.compare(&candidate, &survey).panel_label(i));
        }
    }
    // Do the predicted control differences survive rounding and rate
    // limits? Replace only the test mixer's inputs in memory when the
    // archived mixer blocks playback. This never admits a hardware run.
    use ps3300_core::safety::SafetyLimiter;
    use ps3300_midi::{WireLayout, timeline};
    let mut simulated = image.clone();
    for (i, unit) in UNITS.iter().enumerate() {
        let Some(Ok(move_to)) = comparison.suggestion(i) else { continue };
        let target = CcTarget::Panel(i as u8);
        eprintln!("{unit} guide {move_to:?}");
        if let Some((_, to)) = move_to.scale {
            assert!(simulated.set_cc(target, pn::SG_SCALE, to.encode(Codec::Selector(4))));
        }
        if let Some(fine) = move_to.fine {
            assert!(simulated.set_cc(target, pn::SG_FINE, fine));
        }
    }
    let mut fixture = simulated.patch();
    let guided = pitch::Plan::archived(&simulated, law);
    if evolution::check_comparison(&fixture, None, &guided).is_err() {
        fixture.mixer = HardwarePatch::default().mixer;
        eprintln!("Offline default mixer used");
    }
    let after = fit.compare(&guided, &survey);
    for (i, unit) in UNITS.iter().enumerate() {
        eprintln!("{unit} after · {:?} · {}", guided.key(i), after.panel_label(i));
    }
    if evolution::check_comparison(&fixture, None, &guided).is_err() { return; }
    let layout = WireLayout { global_channel: 5, multi_channel: true };
    let run = |personal| {
        let file = fit.generate(&fixture, evolution::Mode::Detail, None, personal, &guided).unwrap();
        let spec = file.trajectory.unwrap();
        let sent = timeline::trajectory(spec.resolve(&file.patch).unwrap(), fixture.clone(), SafetyLimiter::default(), &layout);
        assert_eq!(sent.end_patch, fixture);
        let mut resos: [Vec<_>; 3] = Default::default();
        let mut notes: [Vec<_>; 3] = Default::default();
        let mut other = Vec::new();
        for (time, batch) in sent.wire(&layout) {
            for msg @ [status, cc, value] in batch {
                let i = usize::from(status & 15);
                match status & 0xf0 {
                    0x90 => notes[i].push((time, cc, value != 0)),
                    0x80 => notes[i].push((time, cc, false)),
                    0xb0 if i < 3 && [pn::RESO_1, pn::RESO_2, pn::RESO_3].contains(&cc) => resos[i].push((time, cc, value)),
                    _ => other.push((time, msg)),
                }
            }
        }
        (resos, notes, other)
    };
    let (standard, notes, rest) = run(None);
    let (personal, repeated, other) = run(Some(&survey));
    assert_eq!(notes, repeated);
    assert_eq!(rest, other);
    for (i, unit) in UNITS.iter().enumerate() {
        let key = guided.key(i).unwrap();
        assert_eq!(notes[i].iter().map(|&(_, k, on)| (k, on)).collect::<Vec<_>>(), [(key, true), (key, false)]);
        let unique = |a: &Vec<_>, b: &Vec<_>| a.iter().filter(|v| !b.contains(*v)).count();
        eprintln!("{unit} {:?} · resonator events only in A {} · only in B {}",
            notes[i], unique(&standard[i], &personal[i]), unique(&personal[i], &standard[i]));
    }
}

#[test]
fn paired_decay_requires_two_complete_increasing_curves_in_either_order() {
    let mut f = Finder {
        protect: [false, true, true],
        pick: 0,
        ..Default::default()
    };
    let home = HardwarePatch::default();
    let draft_decay =
        |f: &Finder| f.draft(Direction::Quack, &home).panels[0][pn::EM_DECAY as usize];
    let standard = draft_decay(&f);
    let survey = serde_json::to_vec(&example_survey()).unwrap();
    let mut check = |a, b, eligible| {
        for (first, second) in [(a, b), (b, a)] {
            let mut p = Profile::decode(&survey).unwrap();
            p.panels[0].decay = first;
            p.panels[0].decay_repeat = second;
            f.individual.data = Some(Ok(p));
            f.individual.route = Some(1);
            let actual = draft_decay(&f);
            assert_eq!(
                actual != standard,
                eligible,
                "{first:?} / {second:?} gave {actual} vs {standard}"
            );
        }
    };
    let good = [Some(100.), Some(170.), Some(350.)];
    check(good, [Some(115.), Some(170.), Some(350.)], true);
    check(good, [Some(100.), Some(170.), None], false);
    check(good, [Some(86.), Some(170.), Some(350.)], false);
    // The means still increase when one pass reverses.
    check(
        [Some(100.), Some(99.), Some(350.)],
        [Some(99.), Some(110.), Some(350.)],
        false,
    );
    check(
        [Some(100.), Some(170.), Some(2000.)],
        [Some(100.), Some(170.), Some(2001.)],
        false,
    );
}

#[test]
fn paired_resonator_limit_is_independent_of_pass_order() {
    let mut p = Profile::decode(&serde_json::to_vec(&example_survey()).unwrap()).unwrap();
    for (other, eligible) in [(1248., true), (1249., false)] {
        for (a, b) in [(1200., other), (other, 1200.)] {
            p.panels[0].bands[1] = [a, 3.];
            p.panels[0].repeat[1] = [b, 3.];
            assert_eq!(p.band(0, 0, 0.55) != 0.55, eligible, "{a} / {b}");
            assert_eq!(p.motion_band(0, 0, 0.55) != 0.55, eligible, "{a} / {b}");
        }
    }
}

#[test]
fn paired_survey_rejects_reused_sources_and_names_the_bad_panel_or_key() {
    use serde_json::json;
    let mut survey = example_survey();
    let decode = |v: &serde_json::Value| Profile::decode(&serde_json::to_vec(v).unwrap());
    assert!(decode(&survey).is_ok());
    survey["panels"][2]["sources"][1] = json!(format!("{:064X}", 10));
    assert!(decode(&survey).err().unwrap().contains("RIGHT reuses"));
    survey["panels"][2]["sources"][1] = json!("z".repeat(64));
    assert!(
        decode(&survey)
            .err()
            .unwrap()
            .contains("RIGHT has an invalid")
    );
    survey["panels"][1]["keys"][11]["attack"] = json!(-1.);
    assert!(decode(&survey).err().unwrap().contains("CENTER MIDI 59"));
    let overflow = example_survey().to_string().replace("-2.0", "1e80");
    assert!(Profile::decode(overflow.as_bytes()).is_err());
}

#[test]
fn invalid_history_keeps_the_keyboard_and_other_warmups_available() {
    use egui_kittest::{Harness, kittest::Queryable};
    let survey = Profile::decode(&serde_json::to_vec(&example_survey()).unwrap()).unwrap();
    let state = Individual {
        data: Some(Ok(survey)),
        route: Some(1),
        tab: 3,
        ..Default::default()
    };
    let editor = HardwarePatch::default();
    let mut h = Harness::new_ui_state(|ui, x: &mut Individual| x.show(ui, &editor), state);
    h.get_by_label_contains("Cannot plot this warm-up");
    h.get_by_label("Temperature series failed validation");
    h.get_by_label("Warm-up 2").click();
    h.run_steps(3);
    h.get_by_label_contains("2 historical checks");
    assert_eq!(h.state().selected().unwrap().panels[2].keys.len(), 49);
    assert!(!valid_session(&[[2.; 4], [2.; 4]]));
    assert!(!valid_session(&[[0.; 4], [5., f32::INFINITY, 1., 2.]]));
    assert!(
        Thermal {
            count: 5,
            low: 20.,
            high: 23.,
            cents_per_c: [0.; 3]
        }
        .valid()
    );
}
