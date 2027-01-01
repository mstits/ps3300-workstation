//! A silent, three-panel comparison. Only the normal exact editor can send an edit.
use super::*;
use ps3300_core::codec::unit_ten_bit_to_cc;
use ps3300_midi::engine::ExactDial;

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Shape {
    Current,
    Tight,
    #[default]
    Vault,
    Reverse,
}

impl Shape {
    // Fractions of RELEASE travel from the PWM measurements. Do not
    // redistribute parts when one is protected. The panel roles stay put.
    fn target(self, i: usize) -> Option<u16> {
        let positions = match self {
            Self::Current => return None,
            Self::Tight => [0.2, 0.5, 0.64],
            Self::Vault => [0.3, 0.6, 0.7],
            Self::Reverse => [0.7, 0.6, 0.3],
        };
        Some((positions[i] * 1023_f64).round() as u16)
    }

    fn proposal(self, protected: [bool; 3]) -> [Option<u16>; 3] {
        std::array::from_fn(|i| self.target(i).filter(|_| !protected[i]))
    }

    fn description(self) -> &'static str {
        match self {
            Self::Current => "Compare the release times already on the panel.",
            Self::Tight => "A short, staggered release for quick chords.",
            Self::Vault => "Let LEFT fade first and RIGHT ring longest.",
            Self::Reverse => "Let RIGHT fade first and LEFT ring longest.",
        }
    }
}

fn tail_ms(position: f64) -> Option<f64> {
    let reading = curves::EM_RELEASE.forward(position);
    (reading.range == curves::Range::Measured).then_some(reading.value)
}

impl Ps3300App {
    pub(super) fn pressure_view(&mut self, ui: &mut Ui, live: &HardwarePatch, reveal: &mut bool) {
        let f = &mut self.lab.finder;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(VFD_CYAN, "PRESSURE LOCK");
            *reveal |= ui
                .selectable_value(&mut f.pressure_r2, false, "Release")
                .changed();
            *reveal |= ui
                .selectable_value(&mut f.pressure_r2, true, "Resonator 2")
                .changed();
        });
        if f.pressure_r2 {
            if f.individual.pressure_resonator(ui, reveal) {
                f.tuning_marks.extend((0..3).map(|i| (i, pn::RESO_2)));
            }
            return;
        }
        let e = &self.engine;
        let stamp = (
            e.route_generation(),
            e.panic_count(),
            e.read(|s| s.history.revision()),
        );
        let home = e
            .image_on_synth()
            .filter(|image| image.patch().diff(live).next().is_none());
        let ready = self.ready_find();
        let f = &mut self.lab.finder;
        let shape = &mut f.pressure;
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (Shape::Current, "Current"),
                (Shape::Tight, "Tight"),
                (Shape::Vault, "Vault"),
                (Shape::Reverse, "Reverse"),
            ] {
                ui.selectable_value(shape, value, label);
            }
        });
        ui.label(if *shape != Shape::Current && f.protect.contains(&true) {
            "Protected panels keep their own release times."
        } else {
            shape.description()
        });
        let original: Option<[u16; 3]> = home
            .as_ref()
            .map(|image| std::array::from_fn(|i| ExactDial::Release.read(image, i)));
        let proposed = shape.proposal(f.protect);
        let times: [Option<f64>; 3] = std::array::from_fn(|i| {
            let value = proposed[i].or_else(|| original.map(|v| v[i]));
            tail_ms(value.map_or_else(
                || f64::from(live.panels[i][pn::EM_RELEASE as usize]) / 127.,
                |raw| f64::from(raw) / 1023.,
            ))
        });
        // Keep the ruler fixed across the short and long ideas. Expand it
        // only when a current or protected tail would run off the end.
        let span = times
            .into_iter()
            .flatten()
            .fold(curves::EM_RELEASE.forward(0.7).value, f64::max);
        egui::Grid::new("pressure-release")
            .min_col_width(1.)
            .spacing(egui::vec2(12., 3.))
            .show(ui, |ui| {
                for column in ["PANEL", "NOW", "DRAFT", "TIME TO −40 dB"] {
                    ui.small(column);
                }
                ui.end_row();
                for (i, name) in UNITS.iter().enumerate() {
                    let color = PANEL_COLORS[i];
                    let cc = live.panels[i][pn::EM_RELEASE as usize];
                    ui.colored_label(color, *name);
                    ui.label(original.map_or_else(|| format!("CC {cc}"), |v| v[i].to_string()));
                    if let Some(raw) = proposed[i] {
                        ui.strong(raw.to_string());
                        if let Some(start) = original {
                            if start[i] != raw {
                                f.marks
                                    .push((i, pn::EM_RELEASE, DialChange::Exact(start[i], raw)));
                            }
                        } else if cc != unit_ten_bit_to_cc(raw) {
                            f.marks.push((
                                i,
                                pn::EM_RELEASE,
                                DialChange::Midi(cc, unit_ten_bit_to_cc(raw)),
                            ));
                        }
                    } else {
                        ui.label(if f.protect[i] { "Protected" } else { "-" });
                    }
                    if let Some(ms) = times[i] {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::ProgressBar::new((ms / span) as f32)
                                    .desired_width(103.)
                                    .desired_height(7.)
                                    .corner_radius(1)
                                    .fill(color),
                            )
                            .on_hover_text(format!("Release estimate · scale 0 to {span:.0} ms"));
                            ui.label(format!("{ms:.0} ms"));
                        });
                    } else {
                        ui.label("Outside curve");
                    }
                    ui.end_row();
                }
            });
        ui.label("After key-up · estimates from a shared curve measured on PWM. Your patch may ring longer.");
        if let Some(warning) = evolution::mixer_warning(&SemanticPatch::from_hardware(live)) {
            ui.colored_label(WARN_ORANGE, warning);
        }
        if *shape == Shape::Current {
            return;
        }
        if !f.protect.contains(&false) {
            ui.label("Allow a panel to compare its release.");
        } else if let (Some(home), Some(original)) = (home, original) {
            let targets = std::array::from_fn(|i| proposed[i].unwrap_or(original[i]));
            if original == targets {
                ui.label("These release settings already match.");
            } else if let Err(why) = ready {
                ui.label(why);
            } else {
                ui.label("Release steps out of 1023. No keys or levels change.");
                if ui.button("Open 10-bit draft").clicked() {
                    // Move only a draft. The exact editor checks the image,
                    // protection and stamp again before offering a trial.
                    f.detail = exact::Detail::releases(home, stamp, f.protect, targets);
                    f.dial = true;
                    f.index = DIALS
                        .iter()
                        .position(|&(cc, _)| cc == pn::EM_RELEASE)
                        .expect("Release in One dial");
                    f.precision = true;
                    f.review = None;
                    f.kept = None;
                    f.message.clear();
                    f.marks.clear();
                }
            }
        } else {
            ui.label(
                "Draft steps out of 1023. Connect and sync the PS-3300 to open the 10-bit editor.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_phrase_needs_the_whole_name() {
        for s in ["Pressure Lock", " pressure LOCK!  ", "pressure lock."] {
            assert!(named_comparison(s, "Pressure Lock"));
        }
        for s in [
            "no pressure lock",
            "lock",
            "pressure",
            "pressure lock and quack",
        ] {
            assert!(!named_comparison(s, "Pressure Lock"));
        }
    }

    #[test]
    fn protected_releases_preserve_panel_roles_at_every_split() {
        for mask in 0..8 {
            let protect = std::array::from_fn(|i| mask & (1 << i) != 0);
            for (shape, roles) in [
                (Shape::Tight, [205, 512, 655]),
                (Shape::Vault, [307, 614, 716]),
                (Shape::Reverse, [716, 614, 307]),
            ] {
                let expected = std::array::from_fn(|i| (!protect[i]).then_some(roles[i]));
                assert_eq!(shape.proposal(protect), expected);
            }
            assert_eq!(Shape::Current.proposal(protect), [None; 3]);
        }
    }

    #[test]
    fn time_uses_the_exact_step_and_stops_at_the_last_measured_point() {
        let ms = |v: u16| tail_ms(f64::from(v) / 1023.);
        assert!(ms(716).unwrap() < ms(717).unwrap());
        assert!(ms(818).is_some());
        assert!(ms(819).is_none());
        assert!(ms(1023).is_none());
    }
}
