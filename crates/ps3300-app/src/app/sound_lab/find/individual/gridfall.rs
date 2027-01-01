//! Silent comparison of three ways to distribute a fifth across the panels.
//! Only keys and paired measurements come into the calculation.
use super::*;
use crate::app::activity::note_name;
use ps3300_core::codec::{Codec, OctaveFootage, ParamValue, SelectorEnum};

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    Same,
    Down,
    Up,
}

struct Band {
    key: u8,
    hz: [f32; 2],
    scale: OctaveFootage,
    low: f64,
    high: f64,
}

struct Row {
    bands: [Band; 3],
    order: [usize; 3],
}

// unit_survey.py rounds each pitch to .001 Hz and .01 cent before
// unit_model.py rounds their mean Hz again and saves the cents difference.
// Bound either order of the takes, including both roundings and f32 storage.
fn bounds(k: &Key, expected: f64) -> Option<[f64; 2]> {
    let mean = f64::from(k.hz);
    let fraction = ((f64::from(k.spread) + 0.0101) * std::f64::consts::LN_2 / 2400.).tanh();
    let low = (mean - 0.0012) * (1. - fraction);
    let high = (mean + 0.0012) * (1. + fraction);
    // Even after file rounding, each take must be possible inside
    // unit_survey.pitch's search window.
    (low >= 0.93 * expected - 0.02 && high <= 1.07 * expected + 0.02).then_some([low, high])
}

impl Band {
    fn read(panel: &Panel, i: usize, key: u8) -> Result<Self, String> {
        let scale = match panel.reference {
            48 => OctaveFootage::Ft4,
            72 => OctaveFootage::Ft16,
            _ => return Err(format!("Check {} SCALE and reload.", UNITS[i])),
        };
        let read = |n: u8| {
            let k = &panel.keys[usize::from(n - 48)];
            let pitch = f64::from(n) + 48. - f64::from(panel.reference);
            let expected = 440. * 2_f64.powf((pitch - 69.) / 12.);
            bounds(k, expected)
                .map(|range| (k.hz, range))
                .ok_or_else(|| {
                    format!("Check {} repeats at {} and reload.", UNITS[i], note_name(n))
                })
        };
        let (a, [low, _]) = read(key)?;
        let (b, [_, high]) = read(key + 7)?;
        Ok(Self {
            key,
            hz: [a, b],
            scale,
            low,
            high,
        })
    }
}

impl Layout {
    fn measure(self, profile: &Profile, root: u8) -> Result<Row, String> {
        if !(48..=89).contains(&root) {
            return Err("Choose a fifth within C3 to C7.".into());
        }
        let keys = match self {
            Self::Same => [root; 3],
            Self::Down if root < 60 => {
                return Err(format!(
                    "CENTER would need {}, below C3. Start at C4 or higher.",
                    note_name(root - 12)
                ));
            }
            Self::Up if root > 77 => {
                return Err(format!(
                    "LEFT would need {}, above C7. Start at F5 or lower.",
                    note_name(root + 19)
                ));
            }
            Self::Down => [root, root - 12, root],
            Self::Up => [root + 12, root, root],
        };
        let read = |i: usize| Band::read(&profile.panels[i], i, keys[i]);
        let bands = [read(0)?, read(1)?, read(2)?];
        let mut order = [0, 1, 2];
        order.sort_by(|&a, &b| bands[a].low.total_cmp(&bands[b].low));
        Ok(Row { bands, order })
    }
}

fn cents(gap: f64) -> String {
    if gap < 1. {
        "<1".into()
    } else {
        gap.floor().to_string()
    }
}

impl Row {
    fn margins(&self) -> [f64; 2] {
        let [a, b, c] = self.order;
        [(a, b), (b, c)].map(|(i, j)| 1200. * (self.bands[j].low / self.bands[i].high).log2())
    }

    fn gap(&self) -> f64 {
        let [low, high] = self.margins();
        low.min(high)
    }

    fn plot(&self, ui: &mut Ui, root: u8) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(124., 20.), egui::Sense::hover());
        // One common pitch axis across all three rows. Lowest is CENTER
        // down at 16', highest is LEFT up at 4', plus room for tuning.
        let x = |hz: f64| {
            let relative = 69. + 12. * (hz / 440.).log2() - f64::from(root);
            rect.left() + 3. + (rect.width() - 6.) * ((relative + 38.) / 59.) as f32
        };
        for (i, band) in self.bands.iter().enumerate() {
            let y = rect.top() + 4. + 6. * i as f32;
            let points = [band.low, band.high].map(|hz| egui::pos2(x(hz), y));
            ui.painter().line_segment(points, (1.5, PANEL_COLORS[i]));
            for end in points {
                ui.painter().circle_filled(end, 2.25, PANEL_COLORS[i]);
            }
        }
        response.on_hover_text("Low to high pitch. From the top, LEFT, CENTER and RIGHT. Each line joins the two notes of a fifth.");
    }

    fn details(&self, ui: &mut Ui, live: &HardwarePatch) {
        let [low, mid, high] = self.order;
        let [a, b] = self.margins();
        let message = match (a > 0., b > 0.) {
            (true, true) => format!(
                "{}   {} cents   {}   {} cents   {}",
                UNITS[low],
                cents(a),
                UNITS[mid],
                cents(b),
                UNITS[high]
            ),
            (false, false) => "All three panels share a register.".into(),
            (false, true) => format!("{} and {} overlap.", UNITS[low], UNITS[mid]),
            (true, false) => format!("{} and {} overlap.", UNITS[mid], UNITS[high]),
        };
        ui.strong(message).on_hover_text("From low to high. Each gap runs from the top note of one panel to the bottom note of the next.");
        let mut differs = false;
        egui::Grid::new("gridfall-notes")
            .min_col_width(1.)
            .spacing(egui::vec2(8., 1.))
            .show(ui, |ui| {
                for header in ["PANEL", "KEYS", "MIDI", "SCALE", "EDITOR", "MEAN Hz"] {
                    ui.small(header);
                }
                ui.end_row();
                for (i, band) in self.bands.iter().enumerate() {
                    let key = band.key;
                    ui.colored_label(PANEL_COLORS[i], UNITS[i]);
                    ui.strong(format!("{} + {}", note_name(key), note_name(key + 7)));
                    ui.label(format!("{key} + {}", key + 7));
                    ui.label(band.scale.label());
                    let editor = OctaveFootage::decode(
                        live.panels[i][pn::SG_SCALE as usize],
                        Codec::Selector(4),
                    );
                    if band.scale == editor {
                        ui.label(editor.label());
                    } else {
                        differs = true;
                        ui.colored_label(WARN_ORANGE, editor.label());
                    }
                    ui.label(format!("{:.2} / {:.2}", band.hz[0], band.hz[1]));
                    ui.end_row();
                }
            });
        if differs {
            ui.colored_label(WARN_ORANGE, "SCALE differs from the saved survey.");
        }
    }
}

pub(super) struct Comparison {
    root: u8,
    layout: Layout,
}

impl Default for Comparison {
    fn default() -> Self {
        Self {
            root: 60,
            layout: Layout::Same,
        }
    }
}

impl Comparison {
    pub(super) fn show(&mut self, ui: &mut Ui, profile: &Profile, live: &HardwarePatch) {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(VFD_CYAN, "GRIDFALL");
            ui.label("Silent · saved survey");
            let fifth = |n| format!("{} and {}", note_name(n), note_name(n + 7));
            egui::ComboBox::from_id_salt("gridfall-root")
                .selected_text(fifth(self.root))
                .width(113.)
                .height(168.)
                .show_ui(ui, |ui| {
                    for n in 48..=89 {
                        ui.selectable_value(&mut self.root, n, fifth(n));
                    }
                })
                .response
                .accessible_name("Choose a fifth");
        });
        ui.label("Move one panel an octave to hear three separate layers. Pitch rises to the right.");
        let choices = [
            (Layout::Same, "Same keys"),
            (Layout::Down, "CENTER down"),
            (Layout::Up, "LEFT up"),
        ]
        .map(|(layout, label)| (layout, label, layout.measure(profile, self.root)));
        egui::Grid::new("gridfall-layers")
            .min_col_width(1.)
            .spacing(egui::vec2(9., 3.))
            .show(ui, |ui| {
                for (layout, label, result) in &choices {
                    ui.selectable_value(&mut self.layout, *layout, *label);
                    if let Ok(row) = result {
                        row.plot(ui, self.root);
                        let gap = row.gap();
                        if gap <= 0. {
                            ui.label("Overlap");
                        } else {
                            ui.colored_label(VFD_CYAN, format!("{} cents gap", cents(gap)))
                                .on_hover_text("Smallest space between layers across both takes. 100 cents is one semitone.");
                        }
                    } else {
                        ui.label("Unavailable");
                    }
                    ui.end_row();
                }
            });
        for (layout, _, result) in &choices {
            if *layout == self.layout {
                match result {
                    Ok(row) => row.details(ui, live),
                    Err(reason) => {
                        ui.colored_label(WARN_ORANGE, reason.as_str());
                    }
                }
            }
        }
        ui.label("Separate takes. Harmonics can still overlap. A gap cannot predict the release.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_every_fifth_in_each_register_without_wrapping() {
        for bits in 0..8 {
            let mut profile = motion_profile();
            for (i, p) in profile.panels.iter_mut().enumerate() {
                if bits & (1 << i) != 0 {
                    p.reference = 72;
                    for key in &mut p.keys {
                        key.hz /= 4.;
                    }
                }
            }
            // The unshifted pair must already occupy different registers.
            let [left, center, right] = profile.panels.each_ref().map(|p| p.reference);
            for root in 48..=89 {
                let same = Layout::Same.measure(&profile, root).unwrap();
                assert!(same.gap() < 0.);
                for (layout, shifted, valid, separated) in [
                    (Layout::Down, 1, root >= 60, left != right),
                    (Layout::Up, 0, root <= 77, center != right),
                ] {
                    let result = layout.measure(&profile, root);
                    assert_eq!(result.is_ok(), valid);
                    if let Ok(row) = result {
                        assert_eq!(row.gap() > 0., separated, "{bits} at {root}");
                        for (i, band) in row.bands.iter().enumerate() {
                            let key = match (i == shifted, layout) {
                                (true, Layout::Down) => root - 12,
                                (true, Layout::Up) => root + 12,
                                _ => root,
                            };
                            assert_eq!(band.key, key);
                            assert_eq!(
                                band.hz[1],
                                profile.panels[i].keys[usize::from(key + 7 - 48)].hz
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn count_repeat_variation_on_both_sides_of_the_gap() {
        let mut profile = motion_profile();
        let p = &mut profile.panels[1];
        p.keys[7].spread = 12.;
        p.keys[12].spread = 16.;
        let split = Layout::Down.measure(&profile, 60).unwrap();
        // Both outside panels are in unison. Put RIGHT in the bass.
        assert!(split.gap() < 0.);
        profile.panels[2].reference = 72;
        for k in &mut profile.panels[2].keys {
            k.hz /= 4.;
        }
        profile.panels[0].keys[12].spread = 16.;
        let row = Layout::Down.measure(&profile, 60).unwrap();
        // Upper boundary loses about 6 + 8 cents from two repeats.
        assert!((485.9..486.1).contains(&row.gap()), "{}", row.gap());
        assert_eq!(row.order, [2, 1, 0]);
        profile.panels[1].keys[7].spread = 900.;
        assert!(Layout::Down.measure(&profile, 60).is_err());
        assert!(Layout::Same.measure(&profile, 60).is_ok());
    }

    #[test]
    fn reject_impossible_pairs_even_with_a_plausible_average() {
        let mut profile = motion_profile();
        profile.panels[2].keys[48].spread = 300.;
        let err = Layout::Same.measure(&profile, 89).err().unwrap();
        assert!(err.contains("RIGHT") && err.contains("C7"));
    }
}
