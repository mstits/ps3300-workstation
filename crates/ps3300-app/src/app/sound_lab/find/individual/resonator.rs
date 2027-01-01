//! A silent comparison of the paired R2 probes. This page has no engine,
//! target patch or draft. A quiet partial can get quieter with R2 engaged.
use super::*;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Position {
    #[default]
    Split,
    All(usize),
}

// unit_survey.py records the sampled harmonic (rounded to 0.1 Hz), not
// the resonator's centre. The profile retains the mean fundamental and
// absolute cents spread, but loses which take ran higher. Allow either
// ordering, with the same order across all three R2 steps.
fn harmonics(p: &Panel) -> Option<[[u8; 2]; 3]> {
    let key = &p.keys[usize::from(p.reference - 48)];
    let mean = f64::from(key.hz);
    let delta = mean * (f64::from(key.spread) * std::f64::consts::LN_2 / 2400.).tanh();
    // Both reference keys sound at C3 in their survey registers. Check
    // both original pitches against unit_survey.pitch's search interval.
    let c3 = 440. * 2_f64.powf((48. - 69.) / 12.);
    if mean - delta < 0.93 * c3 - 0.002 || mean + delta > 1.07 * c3 + 0.002 {
        return None;
    }
    let mut result = [[0; 2]; 3];
    let mut possible = [true; 2];
    for (j, position) in [0.46, 0.60, 0.74].into_iter().enumerate() {
        let centre = 10_f64.powf(1.812 + 2.192 * position);
        for (take, [hz, gain]) in [p.bands[3 + j], p.repeat[3 + j]].into_iter().enumerate() {
            let hz = f64::from(hz);
            if !(0.66 * centre < hz && hz < 1.48 * centre) || gain.abs() > 120. {
                return None;
            }
            let mut found = None;
            for (order, valid) in possible.iter_mut().enumerate() {
                let fundamental = if order == take {
                    mean + delta
                } else {
                    mean - delta
                };
                let n = (hz / fundamental).round();
                // Mean pitch rounded to .001 Hz, spread from two
                // pitches rounded to .01 cents, peak rounded to .1 Hz.
                if !(1.0..=45.).contains(&n) || (hz - n * fundamental).abs() > 0.051 + n * 0.0011 {
                    *valid = false;
                } else if *valid {
                    if found.is_some_and(|old| old != n as u8) {
                        return None;
                    }
                    found = Some(n as u8);
                }
            }
            result[j][take] = found?;
        }
    }
    Some(result)
}

fn describe([a, b]: [u8; 2], first: f32, second: f32, intensity: [Option<u8>; 2]) -> String {
    if let [Some(x), Some(y)] = intensity
        && x != y
    {
        return "INT changed".into();
    }
    if a != b {
        return format!("H{a} / H{b}");
    }
    // Same one-dB repeat guard as the survey correction.
    let word = if (first - second).abs() > 1. || first * second < 0. {
        "differs"
    } else if first < 0. && second < 0. {
        "weaker"
    } else if first > 0. && second > 0. {
        "stronger"
    } else {
        "near zero"
    };
    format!("H{a} {word}")
}

fn intensity_label(pair: [Option<u8>; 2]) -> String {
    match pair {
        [None, None] => "INT unknown".into(),
        [Some(x), Some(y)] if x == y => format!("INT {x}"),
        [x, y] => {
            let show = |n: Option<u8>| n.map_or_else(|| "?".into(), |v| v.to_string());
            format!("INT {} / {}", show(x), show(y))
        }
    }
}

impl Individual {
    /// Return true only when the silent panel guide has a valid survey.
    pub(in super::super) fn pressure_resonator(&mut self, ui: &mut Ui, reveal: &mut bool) -> bool {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Saved takes · silent");
            if ui
                .button("Reload survey")
                .on_hover_text("Read the paired report again and turn off Use my synth.")
                .clicked()
            {
                self.reload();
                *reveal = true;
            }
        });
        let data = match self.data.get_or_insert_with(|| Profile::load(self.path.as_deref())) {
            Ok(data) => data,
            Err(why) => {
                ui.colored_label(WARN_ORANGE, why.as_str());
                return false;
            }
        };
        let mut orders = [[[0; 2]; 3]; 3];
        for (i, p) in data.panels.iter().enumerate() {
            let Some(valid) = harmonics(p).filter(|_| {
                p.r2_intensity_cc
                    .iter()
                    .flatten()
                    .all(|v| (1..=127).contains(v))
            }) else {
                ui.colored_label(
                    WARN_ORANGE,
                    format!("Check {} Resonator 2. The report disagrees with the survey settings or pitch.", UNITS[i]),
                );
                return false;
            };
            orders[i] = valid;
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.r2_position, Position::Split, "Split")
                .on_hover_text("LEFT low · CENTER mid · RIGHT high");
            for (j, label) in ["Low 58", "Mid 76", "High 94"].into_iter().enumerate() {
                ui.selectable_value(&mut self.r2_position, Position::All(j), label);
            }
        });
        ui.label("What Resonator 2 does to one held note, in Hz and dB")
            .on_hover_text("The strongest sampled harmonic, against the same note with resonators off. H5 is the fifth harmonic of the held note. A and B are separate recordings. Each comparison uses the same harmonic with resonators off.");
        for (i, p) in data.panels.iter().enumerate() {
            let j = match self.r2_position {
                Position::Split => i,
                Position::All(j) => j,
            };
            let [first, second] = [p.bands[3 + j], p.repeat[3 + j]];
            let cc = [58, 76, 94][j];
            let scale = if p.reference == 48 { 4 } else { 16 };
            let intensity = p.r2_intensity_cc;
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    PANEL_COLORS[i],
                    format!("{}  {cc}/127", UNITS[i]),
                );
                ui.strong(describe(orders[i][j], first[1], second[1], intensity));
                ui.label(format!(
                    "Key {} · {scale}' · {}",
                    p.reference,
                    intensity_label(intensity)
                )).on_hover_text("MIDI key, SCALE and resonator intensity in the survey. Older reports omit intensity.");
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 26.;
                for (pass, [hz, db]) in [("A", first), ("B", second)] {
                    ui.monospace(format!("{pass}  {hz:6.1}  {db:+.2}"));
                }
            });
        }
        ui.separator();
        ui.label("Negative dB means weaker than off. Cyan rings locate R2.");
        ui.label("Held note · R1 and R3 at 127 · no tail measurement");
        true
    }
}

#[test]
fn same_pitches_must_explain_every_step_and_fit_the_pitch_search() {
    let mut data = motion_profile();
    let p = &mut data.panels[0];
    let set = |p: &mut Panel, low: f32, high: f32| {
        p.keys[0].hz = (low + high) / 2.;
        p.keys[0].spread = 1200. * (high / low).log2();
        for (j, n) in [5., 10., 19.].into_iter().enumerate() {
            p.bands[3 + j] = [(low * n * 10.).round() / 10., -1.];
            p.repeat[3 + j] = [(high * n * 10.).round() / 10., -1.];
        }
    };
    set(p, 130.81, 131.15);
    assert_eq!(harmonics(p), Some([[5, 5], [10, 10], [19, 19]]));
    std::mem::swap(&mut p.bands[4], &mut p.repeat[4]);
    assert!(harmonics(p).is_none());
    set(p, 118., 144.);
    assert!(harmonics(p).is_none());
}

#[test]
fn zero_gain_is_neutral_even_when_the_log_rounded_down_to_negative_zero() {
    let summary = |a, b| describe([5, 5], a, b, [None, None]);
    assert_eq!(summary(-1.2, -0.1), "H5 differs");
    assert_eq!(summary(-0.2, 0.1), "H5 differs");
    assert_eq!(summary(-0., 0.1), "H5 near zero");
    assert_eq!(summary(0., -0.1), "H5 near zero");
}
