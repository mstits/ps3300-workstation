//! Three-panel pulse estimates. Only the saved tuning is evidence here.
use super::*;
use crate::app::activity::note_name;
use ps3300_core::codec::{Codec, OctaveFootage, ParamValue, SelectorEnum};

struct Voice {
    key: u8,
    scale: OctaveFootage,
    hz: f64,
    radius: f64,
    level: f32,
}

impl Voice {
    fn measured(panel: &Panel, pitch: u8) -> Option<Self> {
        let key = pitch + panel.reference - 48;
        let k = panel.keys.get(usize::from(key.checked_sub(48)?))?;
        let hz = f64::from(k.hz);
        // For two readings a,b the report saves m=(a+b)/2 and
        // s=1200*abs(log2(a/b)). Half their separation is m*tanh(s*ln2/2400).
        let radius = hz * (f64::from(k.spread) * std::f64::consts::LN_2 / 2400.).tanh();
        if radius >= hz {
            return None;
        }
        let scale = match panel.reference {
            48 => OctaveFootage::Ft4,
            72 => OctaveFootage::Ft16,
            _ => return None,
        };
        Some(Self {
            key,
            scale,
            hz,
            radius,
            level: k.level,
        })
    }
}

struct Gap {
    pair: &'static str,
    mean_gap: f64,
    low: f64,
    high: f64,
}

impl Gap {
    fn between(pair: &'static str, a: &Voice, b: &Voice) -> Self {
        let mean_gap = (a.hz - b.hz).abs();
        let width = a.radius + b.radius;
        Self {
            pair,
            mean_gap,
            low: (mean_gap - width).max(0.),
            high: mean_gap + width,
        }
    }
}

struct Choice {
    pitch: u8,
    voices: [Voice; 3],
    gaps: [Gap; 3],
    miss: f64,
}

impl Choice {
    fn estimate(profile: &Profile, pitch: u8) -> Option<Self> {
        let [l, c, r] = &profile.panels;
        let left = Voice::measured(l, pitch)?;
        let center = Voice::measured(c, pitch)?;
        let right = Voice::measured(r, pitch)?;
        let mut gaps = [
            Gap::between("L + C", &left, &center),
            Gap::between("L + R", &left, &right),
            Gap::between("C + R", &center, &right),
        ];
        // Keep each pair assigned to the same pulse even if the order
        // can change across readings. Rank by its worst endpoint error.
        gaps.sort_by(|a, b| a.mean_gap.total_cmp(&b.mean_gap));
        let miss = gaps
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let target = (i + 1) as f64;
                (target - g.low).max(g.high - target)
            })
            .fold(0., f64::max);
        Some(Self {
            pitch,
            voices: [left, center, right],
            gaps,
            miss,
        })
    }
}

pub(super) struct Comparison {
    choices: Vec<Choice>,
    selected: usize,
}

impl Comparison {
    pub(super) fn new(profile: &Profile) -> Self {
        let mut choices: Vec<_> = (24..=96)
            .filter_map(|n| Choice::estimate(profile, n))
            .collect();
        choices.sort_by(|a, b| a.miss.total_cmp(&b.miss).then(a.pitch.cmp(&b.pitch)));
        Self {
            choices,
            selected: 0,
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, live: &HardwarePatch) {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(VFD_CYAN, "TWIN MOON SONAR");
            ui.label(format!("Silent · {} shared pitches", self.choices.len()));
        });
        if self.choices.is_empty() {
            ui.label("No usable repeats. Check the paired survey and reload.");
            return;
        }
        ui.label("Find a pitch where the panels beat at 1, 2 and 3 Hz.");
        ui.horizontal_wrapped(|ui| {
            for (i, (name, c)) in ["Closest", "Next"]
                .into_iter()
                .zip(&self.choices)
                .enumerate()
            {
                ui.selectable_value(
                    &mut self.selected,
                    i,
                    format!("{name} {}", note_name(c.pitch)),
                );
            }
            egui::ComboBox::from_id_salt("shared-pitch")
                .selected_text(format!(
                    "Pitch {}",
                    note_name(self.choices[self.selected].pitch)
                ))
                .width(100.)
                .height(168.)
                .show_ui(ui, |ui| {
                    for (i, c) in self.choices.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.selected,
                            i,
                            format!("{}    {:.2} Hz off", note_name(c.pitch), c.miss),
                        );
                    }
                })
                .response
                .accessible_name("Compare shared pitches");
        });
        let choice = &self.choices[self.selected];
        // Half the spacing between targets is a ranking aid, not an audibility limit.
        let fit = if choice.miss < 0.5 {
            "Close match"
        } else {
            "Outside target"
        };
        ui.colored_label(
            if choice.miss < 0.5 {
                VFD_CYAN
            } else {
                WARN_ORANGE
            },
            format!("{fit} · largest miss {:.2} Hz across repeats", choice.miss),
        )
        .on_hover_text("Each pair's full range should stay less than half a hertz from its goal.");
        let mut differs = false;
        egui::Grid::new("survey-registers")
            .min_col_width(1.)
            .spacing(egui::vec2(13., 1.))
            .show(ui, |ui| {
                for header in ["PANEL", "KEY", "MIDI", "SCALE", "EDITOR", "Hz", "dBFS"] {
                    ui.small(header);
                }
                ui.end_row();
                for (i, v) in choice.voices.iter().enumerate() {
                    ui.colored_label(PANEL_COLORS[i], UNITS[i]);
                    ui.strong(note_name(v.key));
                    ui.label(v.key.to_string());
                    ui.label(v.scale.label());
                    let editor = OctaveFootage::decode(
                        live.panels[i][pn::SG_SCALE as usize],
                        Codec::Selector(4),
                    );
                    if v.scale != editor {
                        differs = true;
                        ui.colored_label(WARN_ORANGE, editor.label());
                    } else {
                        ui.label(editor.label());
                    }
                    ui.label(format!("{:.2}", v.hz));
                    ui.label(format!("{:.1}", v.level))
                        .on_hover_text("Steady level in the separate survey takes");
                    ui.end_row();
                }
            });
        if differs {
            ui.colored_label(WARN_ORANGE, "SCALE differs from the saved survey.");
        }
        egui::Grid::new("survey-pulses")
            .min_col_width(1.)
            .spacing(egui::vec2(23., 1.))
            .show(ui, |ui| {
                for header in ["PAIR", "GOAL", "GAP", "REPEAT RANGE"] {
                    ui.small(header);
                }
                ui.end_row();
                for (i, g) in choice.gaps.iter().enumerate() {
                    ui.label(g.pair);
                    ui.label(format!("{} Hz", i + 1));
                    ui.strong(format!("{:.2} Hz", g.mean_gap));
                    ui.label(format!("{:.2} to {:.2} Hz", g.low, g.high));
                    ui.end_row();
                }
            });
        ui.label(
            "Estimates from two takes per panel. No joint recording. Tuning may have changed.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_register_split_uses_only_saved_keys_at_the_same_pitch() {
        for mask in 0..8 {
            let mut profile = motion_profile();
            for (i, p) in profile.panels.iter_mut().enumerate() {
                if mask & (1 << i) != 0 {
                    p.reference = 72;
                    for k in &mut p.keys {
                        k.hz /= 4.;
                    }
                }
            }
            let cmp = Comparison::new(&profile);
            let low = if mask == 7 { 24 } else { 48 };
            let high = if mask == 0 { 96 } else { 72 };
            assert_eq!(cmp.choices.len(), usize::from(high - low + 1));
            for c in &cmp.choices {
                assert!((low..=high).contains(&c.pitch));
                assert!(
                    (c.miss - 3.).abs() < 1e-3,
                    "unison must be outside the target"
                );
                for v in &c.voices {
                    let shift = if v.scale == OctaveFootage::Ft16 {
                        24
                    } else {
                        0
                    };
                    assert!((48..=96).contains(&v.key));
                    assert_eq!(v.key - shift, c.pitch);
                    assert!((v.hz - c.voices[0].hz).abs() < 1e-3);
                }
            }
        }
    }

    #[test]
    fn repeat_spread_can_disqualify_a_perfect_mean() {
        let mut p = motion_profile();
        for (i, panel) in p.panels.iter_mut().enumerate() {
            panel.keys[21].hz = [440., 441., 443.][i];
            panel.keys[21].spread = 0.;
            panel.keys[17].hz = [350., 351., 352.8][i];
        }
        let first = Comparison::new(&p);
        assert_eq!(first.choices[0].pitch, 69);
        assert_eq!(first.choices[0].miss, 0.);
        p.panels[0].keys[21].spread = (1200. * (442_f64 / 438.).log2()) as f32;
        let second = Comparison::new(&p);
        assert_eq!(second.choices[0].pitch, 65);
        let a = Choice::estimate(&p, 69).unwrap();
        assert_eq!(a.gaps[0].pair, "L + C");
        assert_eq!(a.gaps[0].low, 0.);
        assert!((a.gaps[0].high - 3.).abs() < 1e-5);
        assert!((a.miss - 2.).abs() < 1e-5);
        assert_eq!(a.gaps[1].pair, "C + R");
        assert_eq!(a.gaps[1].low, 2.);
    }

    #[test]
    fn unusable_repeats_never_invent_a_pitch() {
        let mut p = motion_profile();
        for k in &mut p.panels[1].keys {
            k.spread = f32::MAX;
        }
        assert!(Comparison::new(&p).choices.is_empty());
        p.panels[1].keys[48].spread = 0.;
        let only = Comparison::new(&p);
        assert_eq!(only.choices.len(), 1);
        assert_eq!(only.choices[0].pitch, 96);
    }
}
