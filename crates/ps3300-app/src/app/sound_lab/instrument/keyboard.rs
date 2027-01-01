//! Saved keyboard measurements. No MIDI or audio calls on this page.
use super::*;
use std::{io::Read, path::Path};

#[derive(Deserialize)]
struct Panel {
    offset: f32,
    references: [[f64; 2]; 5],
    // Offset in cents, Hz, input dBFS, attack ms. Missing readings stay empty.
    keys: Vec<Option<[f32; 4]>>,
}

#[derive(Deserialize)]
pub(super) struct Map {
    version: u8,
    date: String,
    patch: String,
    panels: [Panel; 3],
}

impl Panel {
    fn valid(&self) -> bool {
        self.keys.len() == 49
            && self.offset.abs() <= 48.
            && self.references.windows(2).all(|w| w[0][0] < w[1][0])
            && self
                .references
                .iter()
                .all(|[t, c]| *t > 0. && c.abs() <= 100.)
            && self.keys[12].is_some()
            && self.keys.iter().enumerate().all(|(i, row)| {
                row.is_none_or(|[c, hz, db, attack]| {
                    let expected =
                        440. * 2f32.powf((i as f32 + 48. + self.offset - 69. + c / 100.) / 12.);
                    c.abs() <= 100.
                        && (hz - expected).abs() <= 0.21
                        && (-120. ..=0.).contains(&db)
                        && (0. ..=3000.).contains(&attack)
                })
            })
    }
}

impl Map {
    pub(super) fn read(dir: &Path) -> Option<Self> {
        let path = dir.join("keyboard-v1.json");
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 65536 {
            return None;
        }
        let m: Self = serde_json::from_reader(std::fs::File::open(path).ok()?.take(65536)).ok()?;
        (m.version == 1
            && m.patch.len() <= 128
            && m.date.len() <= 32
            && m.panels.iter().all(Panel::valid))
        .then_some(m)
    }

    pub(super) fn show(&self, ui: &mut Ui, key: &mut usize) {
        ui.label(format!("{} · {}", self.patch, self.date));
        ui.small("Pitch relative to equal temperament, including the patch’s tuning. Click a bar to inspect a key.");
        ui.add(egui::Slider::new(key, 48..=96).text("MIDI key"));
        let names = [
            "C", "C♯", "D", "E♭", "E", "F", "F♯", "G", "A♭", "A", "B♭", "B",
        ];
        ui.strong(format!(
            "{}{} · key {}",
            names[*key % 12],
            *key / 12 - 1,
            key
        ));
        for (p, name) in self.panels.iter().zip(["LEFT", "CENTER", "RIGHT"]) {
            let count = p.keys.iter().flatten().count();
            ui.label(format!(
                "{name}   {count}/49   ·   range {:+.0} semitones",
                p.offset
            ));
            let (r, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width().max(49.), 44.),
                egui::Sense::click_and_drag(),
            );
            let w = r.width() / 49.;
            if let Some(point) = response.interact_pointer_pos() {
                *key = 48 + (((point.x - r.left()) / w) as usize).min(48);
            }
            let paint = ui.painter();
            paint.rect_filled(r, 2., egui::Color32::from_gray(26));
            paint.hline(r.x_range(), r.center().y, (1., egui::Color32::GRAY));
            for (i, row) in p.keys.iter().enumerate() {
                let x = r.left() + w * (i as f32 + 0.5);
                if i + 48 == *key {
                    paint.vline(x, r.y_range(), (w, egui::Color32::from_gray(86)));
                }
                if let Some([c, ..]) = row {
                    let color = if *c >= 0. {
                        KORG_ORANGE
                    } else {
                        egui::Color32::LIGHT_BLUE
                    };
                    paint.line_segment(
                        [
                            egui::pos2(x, r.center().y),
                            egui::pos2(x, r.center().y - 0.21 * c),
                        ],
                        (w * 0.7, color),
                    );
                }
            }
            if let Some([c, hz, db, attack]) = p.keys[*key - 48] {
                ui.label(format!(
                    "{c:+.1} ct   {hz:.1} Hz   {db:.1} dBFS   {attack:.0} ms"
                ));
            } else {
                ui.label("No accepted take for this key");
            }
            let [start, base] = p.references[0];
            let [end, last] = p.references[4];
            ui.small(format!(
                "Key 60 changed {:+.1} ct in {:.1} min · 5 readings",
                last - base,
                (end - start) / 60.
            ));
        }
        ui.small("Elapsed scan time only. No temperature reading or tuning changes.");
    }
}

#[test]
fn reject_bad_pitch_and_unordered_anchors_but_allow_missing_keys() {
    let mut p = Panel {
        offset: -24.,
        references: std::array::from_fn(|i| [i as f64 + 1., 0.]),
        keys: vec![None; 49],
    };
    assert!(!p.valid());
    p.keys[12] = Some([0., 65.4, -38., 730.]);
    assert!(p.valid());
    p.references.swap(2, 3);
    assert!(!p.valid());
    p.references.swap(2, 3);
    p.keys[12] = Some([0., 261.6, -38., 730.]);
    assert!(!p.valid());
}
