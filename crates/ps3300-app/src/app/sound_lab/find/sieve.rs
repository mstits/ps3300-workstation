//! Silent guide to three different tremolo rates. Everything here describes
//! dial settings or targets. A cord list cannot establish physical routing.
use super::*;
use ps3300_core::{cables::JackId, curves::MG1_RATE};
use ps3300_midi::sysex::ProgramImage;

const GOALS: [u8; 3] = [7, 10, 13];

#[derive(Default, PartialEq, Clone, Copy)]
pub(super) enum View {
    #[default]
    Rates,
    Paths,
    Examples,
}

struct Path {
    wave: Mg1Waveform,
    rate: Option<f64>,
    depth: f64,
    on: bool,
    pitch: bool,
    filter: bool,
    sweep: bool,
    rate_cord: bool,
    depth_cord: bool,
}

impl Path {
    fn periodic(&self) -> bool {
        !matches!(self.wave, Mg1Waveform::PinkNoise | Mg1Waveform::WhiteNoise)
    }

    fn set_for_pulse(&self) -> bool {
        self.periodic() && self.on && self.depth > 0.
    }

    fn rate_label(&self) -> String {
        if !self.periodic() {
            "Noise".into()
        } else if self.rate_cord {
            "Check CV".into()
        } else {
            self.rate.map_or_else(|| "Below curve".into(), |hz| format!("{hz:.2}"))
        }
    }

    fn am_label(&self) -> String {
        if !self.on {
            "Off".into()
        } else if self.depth == 0. {
            "Zero depth".into()
        } else if self.depth_cord {
            "Check CV".into()
        } else {
            format!("{:.1}%", 100. * self.depth)
        }
    }

    fn shares(&self) -> &'static str {
        match (self.pitch, self.filter) {
            (true, true) => "Pitch + filter",
            (true, false) => "Pitch",
            (false, true) => "Filter",
            (false, false) => "-",
        }
    }
}

// A single low bit can keep a modulation path open even at CC zero.
// Fall back to editor values as a group when the two copies disagree.
fn inspect(live: &HardwarePatch, image: Option<&ProgramImage>, patch: &SemanticPatch) -> ([Path; 3], bool) {
    let image = image.filter(|x| x.patch().diff(live).next().is_none());
    let paths = std::array::from_fn(|i| {
        let p = &patch.panels[i];
        let unit = |cc, value: f32| {
            image
                .and_then(|x| x.ten_bit(CcTarget::Panel(i as u8), cc))
                .map_or_else(|| f64::from(value), |raw| f64::from(raw) / 1023.)
        };
        let reading = MG1_RATE.forward(unit(pn::MG1_FREQ, p.mg1_freq));
        let cord = |jack| live.virtual_cables.iter().any(|c| c.to == jack);
        let panel = i as u8 + 1;
        Path {
            wave: p.mg1_waveform,
            rate: (reading.range == curves::Range::Measured).then_some(reading.value),
            depth: unit(pn::AMP_MOD, p.amp_mod),
            on: p.amp_mod_on,
            pitch: p.sg_mod_on && unit(pn::SG_MOD_MG1, p.sg_mod_mg1) > 0.,
            filter: p.cutoff_mod_on && unit(pn::DLPF_MOD_MG1, p.cutoff_mod_mg1) > 0.,
            sweep: p.reso_mg2_mod_on,
            rate_cord: cord(JackId::ExtMg1FreqControl(panel)),
            depth_cord: cord(JackId::ExtMg1LevelControl(panel)),
        }
    });
    (paths, image.is_some())
}

fn nearest(hz: u8) -> (u8, f64) {
    let (cc, knob) = MG1_RATE.quantize(MG1_RATE.inverse(f64::from(hz)).knob);
    (cc, MG1_RATE.forward(knob).value)
}

struct Example {
    name: &'static str,
    panel: usize,
    rate_step: u8,
    path: Path,
}

// Read the same quantized start as a patch-only load. Keep JSON, folder
// access and trajectory evaluation out of the frame loop.
fn examples() -> &'static [Example] {
    static EXAMPLES: std::sync::OnceLock<Vec<Example>> = std::sync::OnceLock::new();
    EXAMPLES.get_or_init(|| {
        let mut starts: Vec<_> = ps3300_core::factory::pulse_examples()
            .iter()
            .filter_map(|(_, preset)| {
                let hw = preset.to_hardware();
                let (paths, _) = inspect(&hw, None, &SemanticPatch::from_hardware(&hw));
                let (panel, path) = paths.into_iter().enumerate().find(|(_, p)| p.set_for_pulse())?;
                let rate_step = hw.panels[panel][pn::MG1_FREQ as usize];
                Some(Example { name: &preset.name, panel, rate_step, path })
            })
            .collect();
        starts.sort_by_key(|e| e.panel);
        starts
    })
}

fn compare(ui: &mut Ui, paths: &[Path; 3], marks: &mut Vec<(usize, u8)>) {
    for example in examples() {
        let i = example.panel;
        marks.extend([pn::MG1_FREQ, pn::MG1_WAVEFORM, pn::AMP_MOD_ON, pn::AMP_MOD].map(|cc| (i, cc)));
        ui.colored_label(PANEL_COLORS[i], format!("{}  ·  {}", UNITS[i], example.name));
        egui::Grid::new(("pulse-example", i))
            .min_col_width(46.)
            .spacing(egui::vec2(10., 2.))
            .show(ui, |ui| {
                for title in ["START", "WAVE", "MG1 Hz", "AMP MOD", "MG1 ALSO"] {
                    ui.small(title);
                }
                ui.end_row();
                for (label, path) in [("Yours", &paths[i]), ("Factory", &example.path)] {
                    ui.label(label);
                    ui.label(path.wave.label());
                    ui.label(path.rate_label());
                    ui.label(path.am_label());
                    ui.label(path.shares());
                    ui.end_row();
                }
            });
    }
    ui.label("Hz estimates use LEFT’s curve. Cyan rings mark your dials.");
}

// Equal widths show shape only. Scaling to one time base would hide
// the corners of the much faster triangle in a small window.
pub(super) fn example_legend(ui: &Ui, space: Rect) {
    let p = ui.painter();
    let width = space.width() / examples().len().max(1) as f32;
    for (n, example) in examples().iter().enumerate() {
        let x = space.left() + (n as f32 + 0.5) * width;
        let y = space.top() + 14.;
        let color = PANEL_COLORS[example.panel];
        let span = (width - 36.).min(224.);
        let at = |u: f32, v: f32| Pos2::new(x + span * (u - 0.5), y + 23. - 8. * v);
        let (title, line) = match example.path.wave {
            Mg1Waveform::Rectangle => ("Rectangle chops the level", vec![
                at(0., 1.), at(0.25, 1.), at(0.25, -1.), at(0.5, -1.), at(0.5, 1.),
                at(0.75, 1.), at(0.75, -1.), at(1., -1.),
            ]),
            Mg1Waveform::Triangle => ("Triangle moves pitch and level", vec![
                at(0., -1.), at(0.25, 1.), at(0.5, -1.), at(0.75, 1.), at(1., -1.),
            ]),
            _ => continue,
        };
        p.text(
            Pos2::new(x, y),
            Align2::CENTER_CENTER,
            format!("{}  ·  MG1 STEP {}", UNITS[example.panel], example.rate_step),
            FontId::monospace(12.),
            color,
        );
        p.line(line, Stroke::new(2., color));
        p.text(Pos2::new(x, y + 43.), Align2::CENTER_CENTER, title, FontId::proportional(13.), panel_pen::SILK);
    }
    if space.height() >= 90. {
        p.text(
            Pos2::new(space.center().x, space.top() + 78.),
            Align2::CENTER_CENTER,
            shapes_heading(examples().len()),
            FontId::proportional(12.),
            SILK_SOFT,
        );
    }
}

/// What stands under the drawings of `shown` examples.
fn shapes_heading(shown: usize) -> &'static str {
    if shown == 1 { "Factory MG1 shape  ·  two cycles" } else { "Factory MG1 shapes  ·  two cycles each" }
}

/// What Examples says over `shown` examples.
fn examples_line(shown: usize) -> &'static str {
    if shown == 1 { "One factory sound with a pulse, beside your settings." } else { "Factory sounds with a pulse, beside your settings." }
}

/// One mark per desired pulse in a second. No phase, timing or level observation.
pub(super) fn pulse_legend(ui: &Ui, space: Rect) {
    let p = ui.painter();
    let width = space.width() / 3.;
    for (i, goal) in GOALS.into_iter().enumerate() {
        let x = space.left() + (i as f32 + 0.5) * width;
        let y = space.top() + 18.;
        let color = PANEL_COLORS[i];
        p.text(
            Pos2::new(x, y),
            Align2::CENTER_CENTER,
            format!("{}  ·  AIM {goal} Hz", UNITS[i]),
            FontId::monospace(12.),
            color,
        );
        let span = (width - 32.).min(230.);
        for n in 0..goal {
            let at = x + span * ((f32::from(n) + 0.5) / f32::from(goal) - 0.5);
            p.line_segment([Pos2::new(at, y + 14.), Pos2::new(at, y + 27.)], Stroke::new(3., color));
        }
        if space.height() >= 78. {
            p.text(
                Pos2::new(x, y + 43.),
                Align2::CENTER_CENTER,
                "Target pulses in 1 s",
                FontId::proportional(12.),
                SILK_SOFT,
            );
        }
    }
}

fn panel_table(ui: &mut Ui, paths: &[Path; 3], marks: &mut Vec<(usize, u8)>, signals: bool) {
    let headings = if signals {
        ["PANEL", "WAVE", "AM DIAL", "MG1 ALSO", "MG2 RESO"]
    } else {
        ["PANEL", "MG1 Hz", "GOAL", "CC STEP · Hz", "AMP MOD"]
    };
    egui::Grid::new(("sieve", signals))
        .min_col_width(1.)
        .spacing(egui::vec2(12., 3.))
        .show(ui, |ui| {
            for title in headings {
                ui.small(title);
            }
            ui.end_row();
            for (i, path) in paths.iter().enumerate() {
                ui.colored_label(PANEL_COLORS[i], UNITS[i]);
                if signals {
                    marks.extend([pn::MG1_WAVEFORM, pn::AMP_MOD_ON, pn::AMP_MOD].map(|cc| (i, cc)));
                    ui.label(path.wave.label());
                    ui.label(format!("{} {:.1}%", if path.on { "On" } else { "Off" }, 100. * path.depth));
                    ui.label(path.shares());
                    ui.label(if path.sweep { "Sweep on" } else { "-" });
                } else {
                    marks.push((i, pn::MG1_FREQ));
                    let (cc, rate) = nearest(GOALS[i]);
                    ui.label(path.rate_label());
                    ui.strong(format!("{} Hz", GOALS[i]));
                    ui.label(format!("{cc} · {rate:.2}"));
                    ui.label(path.am_label());
                }
                ui.end_row();
            }
        });
}

impl View {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        live: &HardwarePatch,
        image: Option<&ProgramImage>,
        marks: &mut Vec<(usize, u8)>,
    ) -> bool {
        let patch = SemanticPatch::from_hardware(live);
        let (paths, exact) = inspect(live, image, &patch);
        ui.separator();
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(VFD_CYAN, "VOWEL SIEVE");
            changed |= ui.selectable_value(self, Self::Rates, "Pulse rates").changed();
            changed |= ui.selectable_value(self, Self::Paths, "Signal paths").changed();
            changed |= ui.selectable_value(self, Self::Examples, "Examples").changed();
        });
        ui.label(match self {
            Self::Examples => examples_line(examples().len()),
            Self::Rates | Self::Paths => "Aim for three rhythms in one held vowel.",
        });
        let count = paths.iter().filter(|p| p.set_for_pulse()).count();
        let source = if exact { "10-bit" } else { "Editor CC only" };
        let prefix = if *self == Self::Examples { "Yours  ·  " } else { "" };
        ui.label(format!("{prefix}{count} of 3 set to pulse  ·  {source}  ·  Silent guide"));
        match self {
            Self::Examples => compare(ui, &paths, marks),
            Self::Rates => {
                panel_table(ui, &paths, marks, false);
                ui.label(
                    "Cyan rings mark MG1 frequency. All rates use LEFT’s curve. CC steps show the closest settings.",
                );
                if paths.iter().any(|p| p.pitch || p.filter)
                    || live.virtual_cables.iter().any(|c| matches!(c.from, JackId::Mg1Out(_)))
                {
                    ui.colored_label(WARN_ORANGE, "MG1 is shared. Check Signal paths before turning a dial.");
                }
                // At most one group can match across three panels. Equal
                // settings alone cannot establish a beat or relative phase.
                let mut same = Vec::new();
                for (i, x) in paths.iter().enumerate() {
                    if x.set_for_pulse()
                        && !x.rate_cord
                        && x.rate.is_some()
                        && paths
                            .iter()
                            .enumerate()
                            .any(|(j, y)| j != i && y.set_for_pulse() && !y.rate_cord && x.rate == y.rate)
                    {
                        same.push(UNITS[i]);
                    }
                }
                if !same.is_empty() {
                    ui.label(format!("Matching MG1 settings · {}", same.join(", ")));
                }
            }
            Self::Paths => {
                panel_table(ui, &paths, marks, true);
                ui.label("Cyan rings mark the wave, AMP MOD switch and depth. Noise has no regular pulse.");
                ui.label("MG1 sets the pulse. MG2 sweeps resonators separately.");
            }
        }
        if let Some(reason) = evolution::mixer_warning(&patch) {
            ui.colored_label(WARN_ORANGE, reason);
        }
        if paths.iter().any(|p| p.rate_cord || p.depth_cord) {
            ui.colored_label(WARN_ORANGE, "Check CV · external control may change MG1 rate or depth.");
        }
        ui.label("Check physical cords by hand. Panel edits are live.");
        for c in &live.virtual_cables {
            let status = if c.acknowledged_by_user {
                "Marked · check both plugs"
            } else {
                "Planned"
            };
            ui.small(format!("{status} · {} to {}", c.from.label(), c.to.label()));
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::{cables::VirtualCable, codec::cc_to_unit};

    #[test]
    fn vowel_sieve_is_an_explicit_request() {
        for name in ["Vowel Sieve", "  vowel SIEVE! ", "vowel sieve."] {
            assert!(named_comparison(name, "Vowel Sieve"));
        }
        for name in ["No vowel sieve", "Sieve", "Vowel", "Vowel Sieve and strings"] {
            assert!(!named_comparison(name, "Vowel Sieve"));
        }
    }

    #[test]
    fn examples_follow_the_periodic_am_routes_in_the_factory_starts() {
        let mut active = Vec::new();
        for (_, preset) in ps3300_core::factory::factory_presets() {
            let hw = preset.to_hardware();
            let (paths, _) = inspect(&hw, None, &SemanticPatch::from_hardware(&hw));
            for (i, p) in paths.iter().enumerate().filter(|(_, p)| p.set_for_pulse()) {
                active.push((preset.name.clone(), i, p.wave, p.shares()));
            }
        }
        assert_eq!(active, [
            ("Trance Sixteenth Gate Pad".into(), 1, Mg1Waveform::Rectangle, "-"),
        ]);
        active.sort_by_key(|e| e.1);
        assert_eq!(examples().iter().map(|e| e.rate_step).collect::<Vec<_>>(), [60]);
        let shown: Vec<_> = examples().iter()
            .map(|e| (e.name.to_string(), e.panel, e.path.wave, e.path.shares()))
            .collect();
        assert_eq!(shown, active);
    }

    /// Every line on the page and in the strip under the keys, and the waves drawn in the strip.
    fn shown(mut view: View) -> (Vec<String>, usize) {
        let live = HardwarePatch::default();
        let mut ui = egui_kittest::Harness::new_ui(|ui| {
            view.show(ui, &live, None, &mut Vec::new());
            let space = Rect::from_min_size(ui.cursor().min, egui::vec2(700., 100.));
            ui.allocate_rect(space, egui::Sense::hover());
            if view == View::Examples { example_legend(ui, space) } else { pulse_legend(ui, space) }
        });
        ui.run_steps(4);
        let (mut words, mut waves) = (Vec::new(), 0);
        for clipped in &ui.output().shapes {
            match &clipped.shape {
                egui::Shape::Text(t) => words.push(t.galley.text().to_string()),
                egui::Shape::Path(p) if p.points.len() > 4 && !p.closed && p.stroke.width == 2. => waves += 1,
                _ => {}
            }
        }
        (words, waves)
    }

    /// Seen failing with the old words: three rhythms and "two cycles each" over one drawing.
    #[test]
    fn examples_speak_of_as_many_sounds_as_they_show() {
        let (words, waves) = shown(View::Examples);
        let says = |line: &str| words.iter().any(|w| w == line);
        assert_eq!((words.iter().filter(|w| *w == "Factory").count(), waves), (1, 1), "{words:?}");
        assert!(!says("Aim for three rhythms in one held vowel."), "one example is shown: {words:?}");
        assert!(says("One factory sound with a pulse, beside your settings."), "{words:?}");
        assert!(says("Factory MG1 shape  ·  two cycles"), "one wave is drawn: {words:?}");
        for view in [View::Rates, View::Paths] {
            let (words, _) = shown(view);
            assert!(words.iter().any(|w| w == "Aim for three rhythms in one held vowel."), "{words:?}");
            assert!(UNITS.iter().all(|unit| words.iter().any(|w| w == unit)), "{words:?}");
        }
        assert_eq!(shapes_heading(2), "Factory MG1 shapes  ·  two cycles each");
        assert_eq!(examples_line(2), "Factory sounds with a pulse, beside your settings.");
    }

    #[test]
    fn closest_steps_match_an_exhaustive_search_on_the_shared_curve() {
        for goal in GOALS {
            let (cc, hz) = nearest(goal);
            let error = |value: f64| (value - f64::from(goal)).abs();
            for step in 0..=127 {
                let at = MG1_RATE.forward(f64::from(cc_to_unit(step))).value;
                assert!(error(hz) <= error(at));
                if step == cc {
                    assert_eq!(at, hz);
                }
            }
        }
    }

    #[test]
    fn stale_or_missing_image_cannot_supply_low_bits() {
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        let panel = CcTarget::Panel(1);
        assert!(home.set_ten_bit(panel, pn::AMP_MOD, 1));
        assert!(home.set_ten_bit(panel, pn::MG1_FREQ, 495));
        let mut live = home.patch();
        assert_eq!(live.panels[1][pn::AMP_MOD as usize], 0);
        live.panels[2][pn::EM_RELEASE as usize] ^= 1;
        for image in [Some(&home), None] {
            let (paths, exact) = inspect(&live, image, &SemanticPatch::from_hardware(&live));
            assert!(!exact);
            assert_eq!(paths[1].depth, 0.);
            assert_eq!(paths[1].rate_label(), "9.66");
        }
    }

    #[test]
    fn noise_and_closed_routes_are_distinct_from_a_shared_periodic_wave() {
        for wave in Mg1Waveform::ALL {
            for mask in 0..64 {
                let mut s = SemanticPatch::default();
                let p = &mut s.panels[0];
                p.mg1_waveform = *wave;
                p.amp_mod_on = mask & 1 != 0;
                p.amp_mod = if mask & 2 != 0 { 0.5 } else { 0. };
                p.sg_mod_on = mask & 4 != 0;
                p.sg_mod_mg1 = if mask & 8 != 0 { 0.5 } else { 0. };
                p.cutoff_mod_on = mask & 16 != 0;
                p.cutoff_mod_mg1 = if mask & 32 != 0 { 0.5 } else { 0. };
                let patch = s.to_hardware(Default::default());
                let (paths, _) = inspect(&patch, None, &SemanticPatch::from_hardware(&patch));
                let left = &paths[0];
                assert_eq!(left.set_for_pulse(), wave.index() < 4 && mask & 3 == 3);
                assert_eq!(left.pitch, mask & 12 == 12);
                assert_eq!(left.filter, mask & 48 == 48);
            }
        }
    }

    #[test]
    fn physical_cord_uncertainty_follows_each_destination_and_both_acknowledgments() {
        let mut patch = HardwarePatch::default();
        patch.panels[1][pn::MG1_FREQ as usize] = 0;
        patch.panels[2][pn::AMP_MOD_ON as usize] = 127;
        patch.panels[2][pn::AMP_MOD as usize] = 20;
        for confirmed in [false, true] {
            patch.virtual_cables = [JackId::ExtMg1FreqControl(1), JackId::ExtMg1LevelControl(3)]
                .map(|jack| {
                    let mut cord = VirtualCable::new(JackId::Mg2Out(2), jack, "");
                    cord.acknowledged_by_user = confirmed;
                    cord
                })
                .to_vec();
            let (paths, _) = inspect(&patch, None, &SemanticPatch::from_hardware(&patch));
            assert_eq!(paths[0].rate_label(), "Check CV");
            assert_eq!(paths[1].rate_label(), "Below curve");
            assert_eq!(paths[2].am_label(), "Check CV");
            assert!(!paths[2].rate_cord);
            assert!(!paths[0].depth_cord);
        }
    }
}
