//! Local measurements, never a factory default. A route is not a serial number.
use super::*;
use serde::Deserialize;

#[derive(Clone, Copy, Debug)]
pub(super) struct Panel {
    pub key: u8,
    pub open: f32,
    pub close: f32,
    pub near: [f32; 2],
}
pub(super) type Model = [Panel; 3];

#[derive(Deserialize)]
struct Stroke {
    median_t50_ms: f32,
    median_t90_ms: f32,
    trials: [[f32; 3]; 6],
}
impl Stroke {
    fn delay(&self, sign: f32) -> Option<f32> {
        if self.trials.iter().any(|&[half, near, db]| {
            !(0.0..=30.0).contains(&half) || !(half..=100.).contains(&near) || !db.is_finite() || db * sign < 6.
        }) {
            return None;
        }
        let median = |k: usize| {
            let mut xs = self.trials.map(|v| v[k]);
            xs.sort_by(f32::total_cmp);
            (xs[2] + xs[3]) * 0.5
        };
        let half = median(0);
        (half == self.median_t50_ms && median(1) == self.median_t90_ms && half <= 12.)
            .then_some(half)
    }
}
#[derive(Deserialize)]
struct Record {
    panel: String,
    key: u8,
    cc: u8,
    endpoints: [u8; 2],
    band_hz: [u32; 2],
    single_steps: bool,
    ramp_ms: [f32; 12],
    sha256: String,
    open: Stroke,
    close: Stroke,
}
fn parse(data: &[u8]) -> Option<Model> {
    if data.len() > 32768 {
        return None;
    }
    let records: [Record; 3] = serde_json::from_slice(data).ok()?;
    let mut panels = [None; 3];
    for (n, r) in records.iter().enumerate() {
        let i = UNITS.iter().position(|&u| u == r.panel)?;
        if panels[i].is_some()
            || !matches!(r.key, 48 | 60 | 72)
            || r.cc != pn::DLPF_CUTOFF
            || r.endpoints != [36, 95]
            || r.band_hz != [3800, 6500]
            || !r.single_steps
            || r.ramp_ms != [0.; 12]
            || r.sha256.len() != 64
            || !r.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || records[..n].iter().any(|v| v.sha256.eq_ignore_ascii_case(&r.sha256))
        {
            return None;
        }
        panels[i] = Some(Panel {
            key: r.key,
            open: r.open.delay(1.)?,
            close: r.close.delay(-1.)?,
            near: [r.open.median_t90_ms, r.close.median_t90_ms],
        });
    }
    Some([panels[0]?, panels[1]?, panels[2]?])
}
fn load(path: Option<&std::path::Path>) -> Option<Model> {
    use std::io::Read;
    let path = path?;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 32768 {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(32769)
        .read_to_end(&mut data)
        .ok()?;
    parse(&data)
}
#[derive(Default)]
pub(super) struct Response {
    path: Option<std::path::PathBuf>,
    profile: Option<Option<Model>>,
    enabled: Option<u64>,
}
impl Response {
    pub(super) fn at(data_dir: Option<&std::path::Path>) -> Self {
        Self { path: data_dir.map(|d| d.join("filter-response.json")), ..Self::default() }
    }
    pub fn active(&self, route: u64) -> Option<Model> {
        self.profile
            .flatten()
            .filter(|_| self.enabled == Some(route))
    }
    pub fn dashboard(&mut self, ui: &mut Ui, route: u64) {
        let _ = self.show(ui, route);
        if let Some(Some(model)) = self.profile {
            ui.small("Time to reach 90% of the change · six tests per direction");
            let max = model.iter().flat_map(|p| p.near).fold(25_f32, f32::max);
            for (i, color) in PANEL_COLORS.into_iter().enumerate() {
                let p = model[i];
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_min_width(65.);
                        ui.colored_label(color, UNITS[i]);
                        ui.small(format!("Key {}", p.key));
                    });
                    ui.vertical(|ui| {
                        for (label, t) in ["Open", "Close"].into_iter().zip(p.near) {
                            ui.horizontal(|ui| {
                                ui.add_sized([46., 15.], egui::Label::new(label));
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2((ui.available_width() - 76.).clamp(40., 195.), 7.),
                                    egui::Sense::hover(),
                                );
                                ui.painter()
                                    .rect_filled(rect, 1., egui::Color32::from_gray(50));
                                let mut bar = rect;
                                bar.max.x = rect.min.x + rect.width() * t / max;
                                ui.painter().rect_filled(bar, 1., color);
                                ui.monospace(format!("{t:.1} ms"));
                            });
                        }
                    });
                });
            }
            ui.label("Auto uses the halfway times above the bars for movement from a WAV and filter tests. Use only with this instrument and input.");
        }
    }
    pub fn show(&mut self, ui: &mut Ui, route: u64) -> Option<Model> {
        if self.enabled != Some(route) {
            self.enabled = None;
        }
        let model = *self.profile.get_or_insert_with(|| load(self.path.as_deref()));
        let reload = ui.horizontal_wrapped(|ui| {
            ui.small(if model.is_some() {
                "Local filter timing loaded"
            } else {
                "No valid local filter profile"
            });
            ui.button("Reload timing")
                .on_hover_text("Read filter-response.json again. Auto filter timing will turn off.")
                .clicked()
        }).inner;
        if reload {
            // A replacement report may describe another unit on the same port.
            // Never carry the previous permission across the reload.
            self.enabled = None;
            self.profile = None;
            ui.ctx().request_repaint();
            return None;
        }
        let Some(model) = model else {
            self.enabled = None;
            ui.label("Standard timing is available. Check for three independent panel captures in filter-response.json.");
            return None;
        };
        let mut active = self.enabled.is_some();
        ui.horizontal(|ui|{
            ui.checkbox(&mut active,"Auto filter timing").on_hover_text("Advance cutoff only. Select this for the measured instrument on this connection.");
            ui.small("My PS-3300 · open / close");
        });
        self.enabled = active.then_some(route);
        ui.horizontal(|ui| {
            for (i, color) in PANEL_COLORS.into_iter().enumerate() {
                let p = model[i];
                ui.colored_label(color, format!("{} {}/{} ms", UNITS[i], p.open, p.close))
                    .on_hover_text(format!(
                        "Key {} · median halfway time over six steps per direction",
                        p.key
                    ));
            }
        });
        active.then_some(model)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reloading_timing_disarms_the_previous_profile_even_on_the_same_connection() {
        use egui_kittest::{Harness, kittest::Queryable};
        let model = [Panel { key: 48, open: 9., close: 5., near: [20., 8.] }; 3];
        let response = Response { path: None, profile: Some(Some(model)), enabled: Some(7) };
        let mut h = Harness::new_ui_state(
            move |ui, r: &mut Response| {
                // Supply a replacement locally so the test never reads user files.
                if r.profile.is_none() {
                    let mut replacement = model;
                    replacement[0].open = 11.;
                    r.profile = Some(Some(replacement));
                }
                r.dashboard(ui, 7);
            },
            response,
        );
        assert_eq!(h.state().active(7).unwrap()[0].open, 9.);
        h.get_by_label("Reload timing").click();
        h.run_steps(3);
        assert!(h.state().active(7).is_none());
        h.get_by_label("Auto filter timing").click();
        h.run_steps(3);
        assert_eq!(h.state().active(7).unwrap()[0].open, 11.);
        assert!(h.state().active(8).is_none());
    }

    #[test]
    fn reject_duplicate_or_inconsistent_measurements() {
        use serde_json::json;
        let mut rows: Vec<_> = UNITS
            .iter()
            .enumerate()
            .map(|(i, u)| {
                json!({
                    "panel":u,"key":48,"cc":39,"endpoints":[36,95],"band_hz":[3800,6500],
                    "single_steps":true,"ramp_ms":vec![0;12],"sha256":format!("{i:064x}"),
                    "open":{"median_t50_ms":9,"median_t90_ms":20,"trials":vec![[9,20,25];6]},
                    "close":{"median_t50_ms":5,"median_t90_ms":8,"trials":vec![[5,8,-25];6]}
                })
            })
            .collect();
        let valid = |r: &[_]| parse(&serde_json::to_vec(r).unwrap()).is_some();
        assert!(valid(&rows));
        let mut duplicate = rows.clone();
        duplicate[0]["sha256"] = json!("a".repeat(64));
        duplicate[2]["sha256"] = json!("A".repeat(64));
        assert!(!valid(&duplicate));
        let mut oversized = serde_json::to_vec(&rows).unwrap();
        oversized.resize(32769, b' ');
        assert!(parse(&oversized).is_none());
        let overflow = serde_json::to_string(&rows).unwrap().replace(",25]", ",1e80]");
        assert!(parse(overflow.as_bytes()).is_none());
        rows[2]["open"]["median_t50_ms"] = json!(12);
        assert!(!valid(&rows));
        rows[2] = rows[0].clone();
        assert!(!valid(&rows));
    }
}
