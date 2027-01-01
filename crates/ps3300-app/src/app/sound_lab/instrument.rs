//! Silent, local estimates. Never infer a serial number from MIDI inquiry.
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
struct Take {
    cents_off: f32,
    measured_hz: f32,
    level_dbfs: f32,
    attack_ms: f32,
}
#[derive(Deserialize)]
struct Pair {
    midi: f32,
    takes: [Take; 2],
}
impl Pair {
    fn valid(&self) -> bool {
        (0. ..=127.).contains(&self.midi)
            && self.takes.iter().all(|x| {
                let hz = 440. * 2f32.powf((self.midi - 69. + x.cents_off / 100.) / 12.);
                x.cents_off.abs() <= 100.
                    && (x.measured_hz - hz).abs() <= 0.15
                    && (-120. ..=0.).contains(&x.level_dbfs)
                    && (0. ..=1800.).contains(&x.attack_ms)
            })
    }
    fn cents(&self) -> f32 {
        (self.takes[0].cents_off + self.takes[1].cents_off) * 0.5
    }
    fn hz(&self, delta: f32) -> f32 {
        440. * 2f32.powf((self.midi - 69. + (self.cents() + delta) / 100.) / 12.)
    }
}
#[derive(Deserialize)]
struct Session {
    version: u8,
    date: String,
    patch: String,
    panels: [[Pair; 2]; 3],
}
impl Session {
    fn valid(&self) -> bool {
        self.version == 1
            && self
                .panels
                .iter()
                .all(|[a, b]| a.valid() && b.valid() && b.midi - a.midi == 12.)
    }
    fn display(&self, ui: &mut Ui, key: &mut usize, offset: &mut [f32; 3]) {
        ui.label(format!(
            "{}   ·   {}   ·   12 readings",
            self.date, self.patch
        ));
        ui.horizontal(|ui| {
            ui.selectable_value(key, 0, "C4");
            ui.selectable_value(key, 1, "C5");
            if ui.button("Reset preview").clicked() {
                *offset = [0.; 3];
            }
        });
        let row = self.panels.each_ref().map(|v| &v[*key]);
        ui.small("Measured fundamental, pitch offset and mean attack. Adjust pitch below to explore beating.");
        for (i, x) in row.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.colored_label(PANEL_COLORS[i], UNITS[i]);
                ui.monospace(format!(
                    "{:.1} Hz   {:+.1} ct   {:.0} ms",
                    (x.takes[0].measured_hz + x.takes[1].measured_hz) * 0.5,
                    x.cents(),
                    (x.takes[0].attack_ms + x.takes[1].attack_ms) * 0.5
                ));
            });
            ui.add(
                egui::Slider::new(&mut offset[i], -30. ..=30.)
                    .step_by(0.1)
                    .suffix(" ct")
                    .text(format!("{} shift", UNITS[i])),
            );
        }
        ui.separator();
        ui.colored_label(KORG_ORANGE, "PREDICTED BEATS PER SECOND");
        let top = row.iter().map(|x| x.midi).fold(0., f32::max);
        let partials = row.map(|x| 2f32.powf((top - x.midi) / 12.));
        if partials
            .iter()
            .all(|x| *x <= 8. && (x - x.round()).abs() < 0.001)
        {
            for (i, j) in [(0, 1), (0, 2), (1, 2)] {
                let delta =
                    (row[i].hz(offset[i]) * partials[i] - row[j].hz(offset[j]) * partials[j]).abs();
                let label = format!(
                    "{} ×{:.0}   /   {} ×{:.0}   ·   {:.2} Hz",
                    UNITS[i], partials[i], UNITS[j], partials[j], delta
                );
                ui.add(egui::ProgressBar::new((delta / 6.).min(1.)).text(label));
            }
            ui.small("Harmonic spacing only. Audibility depends on harmonic strength. Bars fill at 6 Hz.");
        } else {
            ui.label("No matching octave partials.");
        }
        ui.separator();
        let errors = self
            .panels
            .each_ref()
            .map(|[a, b]| (a.takes[0].cents_off - b.takes[1].cents_off).abs());
        ui.label(format!(
            "Octave check   ·   {:.1} / {:.1} / {:.1} ct",
            errors[0], errors[1], errors[2]
        ));
        ui.small("First C4 offset compared with the repeated C5. Same session, key class and patch only.");
    }
}

#[derive(Copy, Clone)]
struct Fit {
    lo: f32,
    hi: f32,
    slope: f32,
    base: f32,
    mae: f32,
}
impl Fit {
    fn line(p: &[(f32, f32)]) -> Option<(f32, f32)> {
        let n = p.len() as f32;
        let mean = p.iter().map(|q| q.0).sum::<f32>() / n;
        let y = p.iter().map(|q| q.1).sum::<f32>() / n;
        let spread = p.iter().map(|q| (q.0 - mean).powi(2)).sum::<f32>();
        if spread < 1. {
            return None;
        }
        let slope = p.iter().map(|q| (q.0 - mean) * (q.1 - y)).sum::<f32>() / spread;
        Some((slope, y - slope * mean))
    }
    fn new(mut p: Vec<(f32, f32)>) -> Option<Self> {
        if p.len() < 5 || p.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
            return None;
        }
        p.sort_by(|a, b| a.0.total_cmp(&b.0));
        if p.windows(2).filter(|ab| ab[0].0 != ab[1].0).count() < 4 {
            return None;
        }
        let (slope, base) = Self::line(&p)?;
        let mut mae = 0.;
        for &(x, y) in &p {
            let others: Vec<_> = p.iter().copied().filter(|t| t.0 != x).collect();
            let (m, b) = Self::line(&others)?;
            mae += (y - (m * x + b)).abs();
        }
        Some(Self {
            lo: p[0].0,
            hi: p.last()?.0,
            slope,
            base,
            mae: mae / p.len() as f32,
        })
    }
    fn at(self, x: f32) -> f32 {
        (self.base + self.slope * x.clamp(self.lo, self.hi)).max(0.)
    }
}
struct Curve {
    label: String,
    points: Vec<[f32; 4]>,
    fits: [Fit; 2],
}
fn curves(entries: &[AtlasEntry]) -> Vec<Curve> {
    let mut groups = std::collections::BTreeMap::new();
    for e in entries {
        let Some(x) = &e.explored else { continue };
        let Some((i, hz, ms)) = layers::Layer::reading(e) else {
            continue;
        };
        if e.unit.is_none() || x.moved.len() != 2 || hz > 12000. || ms > x.hold_ms as f32 {
            continue;
        }
        let mut patch = e.knobs;
        let p = &mut patch.panels[i];
        let axes = [p.cutoff, p.em_attack];
        if ["cutoff", "em_attack"]
            .iter()
            .zip(axes)
            .any(|(name, value)| {
                let field = format!("panel_{}.{}", i + 1, name);
                !(0. ..=1.).contains(&value)
                    || !x
                        .moved
                        .get(&field)
                        .is_some_and(|n| (*n - value as f64).abs() < 0.00001)
            })
        {
            continue;
        }
        p.cutoff = 0.;
        p.em_attack = 0.;
        let key = (
            x.run_started_unix_ms,
            i,
            x.key,
            x.hold_ms,
            &x.region,
            &e.patch_name,
        );
        let (base, unit, points) = groups
            .entry(key)
            .or_insert_with(|| (patch, &e.unit, Vec::new()));
        if base != &patch || *unit != &e.unit {
            continue;
        }
        points.push([(axes[0] * 127.).round(), (axes[1] * 127.).round(), hz, ms]);
    }
    groups
        .into_iter()
        .rev()
        .filter_map(|((_, i, k, hold, region, name), (_, _, points))| {
            if points.len() > 60 {
                return None;
            }
            let fit =
                |axis: usize| Fit::new(points.iter().map(|p| (p[axis], p[axis + 2])).collect());
            let fits = [fit(0)?, fit(1)?];
            Some(Curve {
                label: format!("{} · key {k} · {hold} ms · {region} · {name}", UNITS[i]),
                points,
                fits,
            })
        })
        .collect()
}
impl Curve {
    fn display(&self, ui: &mut Ui, controls: &mut [f32; 2]) {
        ui.small(format!(
            "{} takes · lines show local estimates, dots show takes",
            self.points.len()
        ));
        for (i, v) in controls.iter_mut().enumerate() {
            let f = self.fits[i];
            let unit = ["Hz", "ms"][i];
            *v = v.clamp(f.lo, f.hi);
            ui.colored_label(
                VFD_CYAN,
                format!(
                    "{}   ≈ {:.0} {unit}",
                    ["Brightness · spectral centroid", "Attack"][i],
                    f.at(*v)
                ),
            );
            let (r, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 72.), egui::Sense::hover());
            let paint = ui.painter();
            paint.rect_filled(r, 3., Color32::from_rgb(8, 18, 18));
            let ymax = self
                .points
                .iter()
                .map(|p| p[i + 2])
                .fold(f.at(f.hi).max(f.at(f.lo)).max(1.), f32::max);
            let xy = |x: f32, y: f32| {
                egui::pos2(
                    r.left() + 5. + (r.width() - 10.) * (x - f.lo) / (f.hi - f.lo),
                    r.bottom() - 5. - (r.height() - 10.) * y / ymax,
                )
            };
            paint.line_segment(
                [xy(f.lo, f.at(f.lo)), xy(f.hi, f.at(f.hi))],
                (1.5, VFD_CYAN),
            );
            for p in &self.points {
                paint.circle_filled(xy(p[i], p[i + 2]), 2.5, Color32::WHITE);
            }
            paint.circle_filled(xy(*v, f.at(*v)), 5., KORG_ORANGE);
            ui.add(
                egui::Slider::new(v, f.lo..=f.hi)
                    .integer()
                    .text(["Cutoff CC", "Attack CC"][i]),
            );
            ui.small(format!("Mean held-out error   {:.0} {unit}", f.mae));
        }
        ui.small("Each control is fitted separately within this sweep. The other control also varied. Error holds out one control value at a time.");
    }
}
type History = Vec<(f32, [Option<f32>; 3])>;
mod keyboard;
type Loaded = Result<(Option<Session>, Vec<Curve>, History, Option<keyboard::Map>), String>;
fn warmup(log: &[ps3300_core::drift::DriftEntry]) -> History {
    let mut rows = Vec::new();
    let mut anchor = None;
    for entry in log.iter().rev() {
        let Some(m) = entry
            .minutes_since_power_on
            .filter(|m| (0. ..=1440.).contains(m))
        else {
            continue;
        };
        if entry.source != "calibrate_tuning" {
            continue;
        }
        let panel = entry.panels.each_ref().map(|p| {
            p.as_ref()
                .filter(|v| v.keys == 12 && v.bare_cents.abs() < 200.)
                .map(|v| v.bare_cents as f32)
        });
        if panel.iter().all(Option::is_none) {
            continue;
        }
        let epoch = entry.at_unix_s as f64 - m * 60.;
        if (epoch - *anchor.get_or_insert(epoch)).abs() > 180. {
            if rows.len() >= 2 {
                break;
            }
            rows.clear();
            anchor = Some(epoch);
        }
        rows.push((m as f32, panel));
    }
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows
}
fn history(ui: &mut Ui, rows: &History) {
    ui.label("Latest grouped session · 12-key pitch averages in cents");
    ui.small("FINE and tuning knob estimates removed. Instruments of this model share a log. User-supplied times. Isolated readings omitted.");
    if rows.len() < 2 {
        ui.label("Log at least two timed tuning calibrations during a session.");
        return;
    }
    let width = ui.available_width();
    let (r, _) = ui.allocate_exact_size(Vec2::new(width, 115.), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(r, 3., Color32::from_rgb(8, 18, 18));
    let values = rows.iter().flat_map(|(_, a)| a.iter().flatten().copied());
    let lo = values.clone().fold(0., f32::min) - 2.;
    let hi = values.fold(0., f32::max) + 2.;
    let end = rows.last().unwrap().0.max(1.);
    let xy = |m: f32, y: f32| {
        egui::pos2(
            r.left() + 6. + (width - 12.) * m / end,
            r.bottom() - 6. - (r.height() - 12.) * (y - lo) / (hi - lo),
        )
    };
    painter.line_segment([xy(0., 0.), xy(end, 0.)], (1., Color32::GRAY));
    let colors = PANEL_COLORS;
    for (i, color) in colors.into_iter().enumerate() {
        let mut last = None;
        for &(m, v) in rows {
            if let Some(y) = v[i] {
                let p = xy(m, y);
                if let Some((prev, at)) = last
                    && m - at <= 15.
                {
                    painter.line_segment([prev, p], (1., color));
                }
                painter.circle_filled(p, 3., color);
                last = Some((p, m));
            }
        }
    }
    ui.small(format!("0 to {end:.0} min  ·  gaps over 15 min left open"));
    ui.horizontal(|ui| {
        ui.monospace("  MIN   ");
        for (name, c) in UNITS.iter().zip(colors) {
            ui.colored_label(c, RichText::new(format!("{name:>8}")).monospace());
        }
    });
    for (m, v) in rows.iter().rev().take(12) {
        let text = v.map(|x| x.map_or_else(|| "      -".to_owned(), |c| format!("{c:+7.2}")));
        ui.monospace(format!(
            "{m:5.1}    {}   {}   {}",
            text[0], text[1], text[2]
        ));
    }
    ui.small("Latest 12 observations at most. No temperature sensor or automatic correction.");
}

#[derive(Default)]
pub(super) struct Model {
    profiles: Option<ps3300_core::profile::ProfileStore>,
    pending: Option<Receiver<Loaded>>,
    data: Option<Session>,
    map: Option<keyboard::Map>,
    map_key: usize,
    curves: Vec<Curve>,
    index: usize,
    controls: [f32; 2],
    offset: [f32; 3],
    key: usize,
    tab: u8,
    history: History,
    error: String,
}
impl Model {
    pub(super) fn tab_drift(&mut self) { self.tab=4; }
    pub(super) fn tracking(&self) -> bool { self.tab == 4 }
    pub(super) fn with_profiles(profiles: Option<ps3300_core::profile::ProfileStore>) -> Self {
        Self { profiles, ..Self::default() }
    }
    fn load(&mut self, store: AtlasStore) {
        let profiles = self.profiles.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error.clear();
        std::thread::spawn(move || {
            let result = store.read(None).map(|a| {
                let session = store.dir().and_then(|d| {
                    let p = d.join("my-instrument-v1.json");
                    let m = p.symlink_metadata().ok()?;
                    if !m.is_file() || m.len() > 65536 {
                        return None;
                    }
                    serde_json::from_slice::<Session>(&std::fs::read(p).ok()?)
                        .ok()
                        .filter(Session::valid)
                });
                let history = a
                    .entries
                    .iter()
                    .rev()
                    .find_map(|e| e.unit.as_ref())
                    .and_then(|unit| {
                        let store = profiles.as_ref()?;
                        let key = ps3300_core::profile::unit_key(
                            &unit.manufacturer,
                            unit.family,
                            unit.member,
                        );
                        ps3300_core::drift::DriftLog::new(store.dir(), &key)
                            .read()
                            .ok()
                            .map(|(log, _)| warmup(&log))
                    })
                    .unwrap_or_default();
                let map = store.dir().and_then(keyboard::Map::read);
                (session, curves(&a.entries), history, map)
            });
            let _ = tx.send(result);
        });
    }
    pub(super) fn show(&mut self, ui: &mut Ui, store: &AtlasStore) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok((s, c, h, map))) => {
                    self.map = map;
                    self.map_key = 60;
                    self.history = h;
                    self.data = s;
                    self.curves = c;
                    self.pending = None;
                    self.index = 0;
                    self.controls = [108., 57.];
                    self.offset = [0.; 3];
                    if !self.tracking() { self.tab = if self.map.is_some() { 3 } else { u8::from(self.data.is_none()) }; }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                    return;
                }
                other => {
                    self.error = match other {
                        Ok(Err(e)) => e,
                        _ => "Profile load interrupted".into(),
                    };
                    tracing::warn!("Could not read the measurements of this instrument. {}", self.error);
                    self.pending = None;
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(KORG_ORANGE, "MY PS-3300");
            if self.map.is_some() { ui.selectable_value(&mut self.tab, 3, "Keyboard"); }
            ui.selectable_value(&mut self.tab, 0, "Pitch");
            ui.selectable_value(&mut self.tab, 1, "Tone");
            ui.selectable_value(&mut self.tab, 2, "History");
            ui.selectable_value(&mut self.tab, 4, "Drift");
            if ui.button("Refresh").clicked() {
                self.load(store.clone());
            }
        });
        if self.tracking() { return; }
        ui.small("Saved measurements on this Mac · silent preview · no synth edits");
        if !self.error.is_empty() {
            home_short::label(ui, Some(WARN_ORANGE), &self.error);
            return;
        }
        if self.tab == 3 && let Some(m) = &self.map {
            m.show(ui, &mut self.map_key);
        } else if self.tab == 2 {
            history(ui, &self.history);
        } else if self.tab == 1 {
            if self.curves.is_empty() {
                ui.label("Use Measure to save a sweep with at least five distinct cutoff and attack settings.");
                return;
            }
            egui::ComboBox::from_id_salt("instrument curve")
                .selected_text(&self.curves[self.index].label)
                .width(ui.available_width() - 12.)
                .show_ui(ui, |ui| {
                    for (i, c) in self.curves.iter().enumerate() {
                        ui.selectable_value(&mut self.index, i, &c.label);
                    }
                });
            self.curves[self.index].display(ui, &mut self.controls);
        } else if let Some(s) = &self.data {
            s.display(ui, &mut self.key, &mut self.offset);
        } else {
            ui.label("No valid paired C4 and C5 profile on this Mac. Tone curves use your Sound Lab measurements.");
        }
    }
}
impl Lab {
    pub(in crate::app) fn open_instrument(&mut self) {
        self.open = true;
        self.page = Page::Instrument;
        self.instrument.tab=0;
        self.instrument.load(self.store.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warmup_separates_power_cycles_and_omits_partial_calibrations() {
        use ps3300_core::drift::{DriftEntry, PanelDrift};
        let entry = |at, min, keys| DriftEntry {
            at_unix_s: at,
            minutes_since_power_on: Some(min),
            source: "calibrate_tuning".into(),
            panels: [
                Some(PanelDrift {
                    mean_cents: 1.,
                    bare_cents: 2.,
                    keys,
                }),
                None,
                None,
            ],
            pair: None,
            session: None,
        };
        let h = warmup(&[
            entry(1000, 1., 12),
            entry(9000, 0., 12),
            entry(9600, 10., 1),
            entry(10200, 20., 12),
            entry(40000, 230., 12),
        ]);
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].0, 0.);
        assert_eq!(h[1].1, [Some(2.), None, None]);
    }
    #[test]
    fn fit_is_bounded_and_holds_out_all_repeats_of_a_setting() {
        let mut rows: Vec<_> = (0..6).map(|x| (x as f32, 10. + 2. * x as f32)).collect();
        let f = Fit::new(rows.clone()).unwrap();
        assert_eq!((f.at(-9.), f.at(3.), f.at(6.)), (10., 16., 20.));
        assert!(f.mae < 0.001);
        rows.extend([(1., 32.); 8]);
        assert!(Fit::new(rows).unwrap().mae > 10.);
        assert!(Fit::new(vec![(1., 10.); 20]).is_none());
        assert!(Fit::new(vec![(f32::NAN, 10.); 20]).is_none());
    }
    #[test]
    fn octave_factor_is_preserved_before_preview_shift() {
        let pair = |midi: f32, hz: f32| Pair {
            midi,
            takes: std::array::from_fn(|_| Take {
                cents_off: 0.,
                measured_hz: hz,
                level_dbfs: -30.,
                attack_ms: 130.,
            }),
        };
        let left = pair(60., 261.6);
        let right = pair(36., 65.4);
        assert!(left.valid() && right.valid());
        assert!((left.hz(0.) - 4. * right.hz(0.)).abs() < 0.001);
        assert!(left.hz(5.) - right.hz(0.) * 4. > 0.7);
        assert!(!pair(60., 65.4).valid());
    }
    #[test]
    fn response_requires_same_run_patch_and_key() {
        use ps3300_core::{
            atlas::{Descriptors, Explored},
            profile::UnitIdentity,
        };
        let mut rows = Vec::new();
        for n in 1..=5 {
            let v = n as f32 / 10.;
            let mut patch = SemanticPatch::default();
            patch.panels[0].cutoff = v;
            patch.panels[0].em_attack = v;
            let point = Explored {
                region: "Test".into(),
                run_started_unix_ms: 1,
                take: n,
                key: 60,
                hold_ms: 900,
                moved: [
                    ("panel_1.cutoff".into(), v as f64),
                    ("panel_1.em_attack".into(), v as f64),
                ]
                .into(),
                descriptors: Descriptors {
                    verdict: "ok".into(),
                    centroid_hz: Some(1200. + v),
                    attack_ms: Some(70.),
                    ..Default::default()
                },
            };
            rows.push(
                AtlasEntry::explored(
                    point,
                    "test",
                    patch,
                    Some(UnitIdentity::new("test", &[66], 238, 1, [3, 0, 1, 0])),
                    [None; 3],
                    0,
                )
                .unwrap(),
            );
        }
        assert_eq!(curves(&rows).len(), 1);
        for change in 0..5 {
            let mut data = rows.clone();
            let e = &mut data[2];
            let x = e.explored.as_mut().unwrap();
            match change {
                0 => x.run_started_unix_ms += 1,
                1 => x.key += 1,
                2 => e.knobs.panels[1].cutoff = 0.386,
                3 => x.descriptors.verdict = "wrong_note".into(),
                _ => e.unit = None,
            }
            assert!(curves(&data).is_empty());
        }
    }
}
