//! Compare a fixed spectrum and a moving one under identical loudness cues.
use super::*;
use ps3300_core::{
    semantic::PartialSemanticPatch,
    trajectory::{
        EasingCurve, NoteAction, TrajectoryKeyframe, TrajectoryNoteEvent, TrajectorySpec,
    },
    voice_match::{Matched, VoiceMatch},
};
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Fixed,
    Motion,
    Detail,
    Probe(usize),
}

#[derive(Clone, Default)]
pub(super) struct PathFit {
    steps: Vec<(Matched, f32)>,
    fixed: Option<Matched>,
    pub(super) detail: Vec<(Matched, f32)>,
    // Keep the exact section used for these targets, even if the WAV on
    // disk is later replaced. The name alone cannot identify the sound.
    pub(super) source: Vec<ps3300_audio::wav::TimedEnvelope>,
}
pub(super) fn learn(frames: &[(Option<[f32; 28]>, f32)], goal: [f32; 28]) -> PathFit {
    let coarse: Vec<_> = frames.iter().step_by(2).copied().collect();
    let mut fit = fit_path(&coarse, goal, false);
    fit.detail = fit_path(frames, goal, true).steps;
    fit.source = frames.to_vec();
    fit
}
fn fit_path(frames: &[(Option<[f32; 28]>, f32)], goal: [f32; 28], detail: bool) -> PathFit {
    let mut fit = PathFit::default();
    let mut model = VoiceMatch::default();
    // Fit the control to the exact interval played, even for long recordings.
    let mut voiced = frames.iter().filter_map(|(v, _)| *v).collect::<Vec<_>>();
    let goal = if voiced.is_empty() {
        goal
    } else {
        std::array::from_fn(|k| {
            voiced.sort_by(|a, b| a[k].total_cmp(&b[k]));
            voiced[voiced.len() / 2][k]
        })
    };
    for _ in 0..16 {
        model.follow(&goal)
    }
    fit.fixed = model.found().copied();
    let peak = frames
        .iter()
        .filter(|(v, _)| v.is_some())
        .map(|(_, db)| *db)
        .fold(f32::MIN, f32::max);
    model = VoiceMatch::default();
    for (index, (v, db)) in frames.iter().enumerate() {
        // Extra observations refine the middle of a leg without moving the
        // optimizer off the original 50 ms path for all subsequent frames.
        let mut midpoint;
        let model = if detail && index % 2 == 1 {
            midpoint = model.clone();
            &mut midpoint
        } else {
            &mut model
        };
        if let Some(v) = v {
            model.follow(v);
            model.follow(v);
        }
        if let Some(m) = model.found() {
            fit.steps.push((
                *m,
                if v.is_some() {
                    (*db - peak).clamp(-40., 0.)
                } else {
                    -80.
                },
            ));
        }
    }
    fit
}
fn frame(ms: u64, total: u64, patch_target: PartialSemanticPatch) -> TrajectoryKeyframe {
    TrajectoryKeyframe {
        time_norm: ms as f32 / total as f32,
        easing: EasingCurve::Linear,
        patch_target,
        note_events: vec![],
        physical: None,
    }
}
pub(super) const DETAIL_MS: u64 = 25;

fn mix_db(m: &Matched, panel: usize, db: f32) -> f64 {
    m.under_db[panel].min(0.) + f64::from(db)
}

// Filter measurements must repeat their original physical key even
// when a different key would bring the oscillator closer to C3.
fn probe_key(scale: OctaveFootage) -> Option<u8> {
    match scale {
        OctaveFootage::Ft16 => Some(72),
        OctaveFootage::Ft8 => Some(60),
        OctaveFootage::Ft4 => Some(48),
        OctaveFootage::Ft2 => None,
    }
}

fn mixer_checks(base: &SemanticPatch, i: usize) -> (bool, bool) {
    (base.mixer.channel_on(i), base.mixer.channel_volume(i) < 0.1)
}

fn mixer_issue(base: &SemanticPatch, i: usize) -> Option<String> {
    let reason = match mixer_checks(base, i) {
        (true, false) => return None,
        (false, false) => "off",
        (true, true) => "below 10%",
        (false, true) => "off and below 10%",
    };
    Some(format!("{} {reason}", UNITS[i]))
}

fn play_key(base: &SemanticPatch, i: usize, timing: Option<response::Model>, pitch: Option<&pitch::Plan>) -> Result<u8, String> {
    let unit = UNITS[i];
    if let Some(issue) = mixer_issue(base, i) {
        return Err(format!("Check the mixer · {issue}."));
    }
    let key = match pitch {
        Some(plan) => plan.key(i)?,
        None => probe_key(base.panels[i].scale)
            .ok_or_else(|| format!("{unit} needs 4', 8' or 16' for a filter test."))?,
    };
    if timing.is_some_and(|model| model[i].key != key || probe_key(base.panels[i].scale) != Some(key)) {
        return Err(format!("{unit} key {key} or octave differs from calibration. Turn off Auto filter timing or restore the measured tuning."));
    }
    Ok(key)
}

pub(super) fn mixer_warning(base: &SemanticPatch) -> Option<String> {
    let issues = (0..3).filter_map(|i| mixer_issue(base, i)).collect::<Vec<_>>();
    (!issues.is_empty()).then(|| format!("Mixer · {}", issues.join(" · ")))
}

/// Use the live controls even after the first manual change revokes review.
/// Marks are paint only. Ordinary panel edits still own all changes and undo.
pub(super) fn guide_mixer(ui: &mut Ui, live: &HardwarePatch) -> Vec<u8> {
    use ps3300_core::cc::mixer;
    let base = SemanticPatch::from_hardware(live);
    let mut marks = Vec::new();
    let Some(reason) = mixer_warning(&base) else { return marks };
    let mut labels = Vec::new();
    for i in 0..3 {
        let (on, low) = mixer_checks(&base, i);
        if low {
            marks.push(mixer::CH_VOLUME[i]);
            labels.push(format!("CH-{} VOLUME", i + 1));
        }
        if !on {
            marks.push(mixer::CH_ON[i]);
            labels.push(format!("CH-{} SIGNAL", i + 1));
        }
    }
    ui.colored_label(WARN_ORANGE, reason);
    ui.colored_label(VFD_CYAN, format!("Cyan rings · {}", labels.join(" · ")));
    ui.label("Mixer edits are live. Monitor quietly. Check levels before switching on. Review again with all three at 10% or more.");
    marks
}

pub(super) fn check_comparison(live: &HardwarePatch, timing: Option<response::Model>, pitch: &pitch::Plan) -> Result<(), String> {
    let base = SemanticPatch::from_hardware(live);
    if let Some(reason) = mixer_warning(&base) {
        return Err(format!("{reason}. Monitor quietly. Enable all three at 10% or more, then review again."));
    }
    for i in 0..3 {
        play_key(&base, i, timing, Some(pitch))?;
    }
    Ok(())
}

fn survey_fit(pitch: &pitch::Plan, i: usize, profile: &individual::Profile) -> Result<(), PanelFit> {
    let key = pitch.key(i).map_err(|_| PanelFit::Unsupported)?;
    let reference = profile.reference_key(i);
    if key != reference {
        return Err(PanelFit::OtherKey { key, reference });
    }
    let cents = pitch.hz(i).and_then(|hz| profile.pitch_difference(i, hz)).ok_or(PanelFit::Unsupported)?;
    if cents.abs() > individual::SURVEY_CENTS {
        return Err(PanelFit::OtherPitch(cents));
    }
    Ok(())
}

fn resonators(m: &Matched, i: usize, paired: Option<&individual::Profile>) -> [f32; 3] {
    std::array::from_fn(|b| {
        let x = m.reso[i][b];
        paired.map_or(x, |p| p.motion_band(i, b, x)) as f32
    })
}

#[derive(Debug, PartialEq)]
pub(super) enum PanelFit {
    Unsupported,
    OtherKey { key: u8, reference: u8 },
    OtherPitch(f64),
    Standard,
    Adjusted { frames: usize, peak: f32, bands: [bool; 3] },
}

pub(super) struct Comparison {
    panels: [PanelFit; 3],
    guides: [Guide; 3],
    total: usize,
}

struct Guide {
    key: u8,
    hz: f64,
    reach_only: bool,
    change: Option<Result<pitch::Suggestion, pitch::Block>>,
}

impl Guide {
    fn conflict(&self, i: usize, timing: Option<response::Model>) -> bool {
        timing.is_some_and(|t| t[i].key != self.key
            || matches!(&self.change, Some(Ok(step)) if step.key != t[i].key))
    }
}

impl Comparison {
    #[cfg(test)]
    pub(super) fn suggestion(&self, i: usize) -> Option<&Result<pitch::Suggestion, pitch::Block>> {
        self.guides[i].change.as_ref()
    }

    pub(super) fn differs(&self) -> bool {
        self.panels.iter().any(|fit| matches!(fit, PanelFit::Adjusted { .. }))
    }

    pub(super) fn panel_label(&self, i: usize) -> String {
        match &self.panels[i] {
            PanelFit::Unsupported => "Outside pitch range".into(),
            PanelFit::OtherKey { reference, .. } => format!("Standard · surveyed at MIDI {reference}"),
            PanelFit::OtherPitch(cents) => format!("Standard · {cents:+.1}c vs survey"),
            PanelFit::Standard => "Standard · same targets".into(),
            PanelFit::Adjusted { bands, .. } => {
                let names = ["R1", "R2", "R3"].into_iter().zip(bands)
                    .filter_map(|(name, &changed)| changed.then_some(name)).collect::<Vec<_>>();
                format!("Survey adjusts {}", names.join(" + "))
            }
        }
    }

    /// The marks are paint only. Even a perfect hypothetical match can
    /// never enable B or change the pitch plan used for playback.
    pub(super) fn guide(&self, ui: &mut Ui, timing: Option<response::Model>) -> Vec<(usize, u8)> {
        if self.panels.iter().all(|p| matches!(p, PanelFit::Standard | PanelFit::Adjusted { .. })) {
            if !self.differs() {
                ui.label("No change for this clip. Keep your tuning and use A or try another recording.");
            }
            return Vec::new();
        }
        ui.collapsing("Check tuning for B", |ui| {
            let mut marks = Vec::new();
            ui.label("For C3, match each survey key within 10 cents.");
            for (i, name) in UNITS.iter().enumerate() {
                let panel = &self.guides[i];
                let reason = match &panel.change {
                    None => "No change for this clip",
                    Some(Err(pitch::Block::FineResolution)) => "Keep the 10-bit FINE setting",
                    Some(Err(pitch::Block::OtherTuning)) => "Check COARSE and temperament",
                    Some(Ok(_)) if panel.conflict(i, timing) =>
                        "Check Auto filter timing under More playback",
                    Some(Ok(step)) if step.scale.is_none() && step.fine.is_none() =>
                        "Already set for C3",
                    Some(Ok(step)) => {
                        let mut moves = Vec::new();
                        if let Some((from, to)) = step.scale {
                            moves.push(format!("SCALE {} to {}", from.label(), to.label()));
                            marks.push((i, pn::SG_SCALE));
                        }
                        if let Some(cc) = step.fine {
                            let face = ps3300_core::codec::cc_to_bipolar(cc, 5.);
                            moves.push(format!("FINE to {face:+.1} (CC {cc})"));
                            marks.push((i, pn::SG_FINE));
                        }
                        ui.colored_label(PANEL_COLORS[i], format!("{name}   {}", moves.join(" · ")));
                        if panel.reach_only {
                            ui.small(format!("MIDI {} for the shared C3 only. Standard targets.", step.key));
                        } else {
                            ui.small(format!("MIDI {} · {:.2} Hz measured · predicted gap {:+.1} cents",
                                panel.key, panel.hz, step.cents));
                        }
                        continue;
                    }
                };
                ui.label(format!("{name}   {reason}"));
            }
            if marks.is_empty() {
                ui.label("Keep your sound. Use A when available or try another clip.");
            } else {
                ui.label("Cyan rings mark live controls. Release keys first. Review again after each edit.");
                ui.label("Click SCALE to step. Hover over FINE and use Shift + arrows. Undo reverses one edit.");
            }
            marks
        }).body_returned.unwrap_or_default()
    }

    pub(super) fn show(&self, ui: &mut Ui) {
        let heading = if self.differs() {
            "What changes in B?"
        } else {
            "B matches A · why?"
        };
        ui.collapsing(heading, |ui| {
            for (name, panel) in UNITS.iter().zip(&self.panels) {
                let summary = match panel {
                    PanelFit::Unsupported => "The selected pitch is outside this panel's range.".into(),
                    PanelFit::OtherKey { key, reference } => format!("MIDI {key} differs from the survey key {reference}. Using standard settings."),
                    PanelFit::OtherPitch(_) => "Estimated pitch differs from the survey by over 10 cents. Using standard settings.".into(),
                    PanelFit::Standard => "No adjustment from the paired readings for this clip.".into(),
                    PanelFit::Adjusted { frames, peak, .. } => format!(
                        "{frames}/{} frames adjusted · up to {peak:.2} CC steps", self.total
                    ),
                };
                ui.label(format!("{name}   {summary}"));
            }
            ui.small("These are resonator targets before timing and MIDI rounding. Small differences may sound identical.");
        });
    }
}

impl PathFit {
    #[cfg(test)]
    pub(super) fn set_survey_targets(&mut self) {
        for (m, _) in &mut self.detail {
            m.reso = [[0.55; 3], [0.55; 3], [0.2; 3]];
        }
    }

    /// Compare the same floating point targets as the 25 ms generator.
    /// A frame counts once even when several resonator bands move.
    pub(super) fn compare(&self, pitch: &pitch::Plan, profile: &individual::Profile) -> Comparison {
        // Count actual target changes first. Matching the measured pitch
        // cannot help when the clip never visits an affected band.
        let potential: [_; 3] = std::array::from_fn(|i| {
            let mut peak = 0_f32;
            let mut frames = 0;
            let mut bands = [false; 3];
            for (m, _) in &self.detail {
                let a = resonators(m, i, None);
                let b = resonators(m, i, Some(profile));
                if a != b {
                    frames += 1;
                    for ((x, y), changed) in a.into_iter().zip(b).zip(&mut bands) {
                        *changed |= x != y;
                        peak = peak.max((x - y).abs() * 127.);
                    }
                }
            }
            if frames == 0 { PanelFit::Standard } else { PanelFit::Adjusted { frames, peak, bands } }
        });
        let affects = potential.each_ref().map(|p| matches!(p, PanelFit::Adjusted { .. }));
        let guides = std::array::from_fn(|i| {
            let reach_only = !affects[i] && affects.contains(&true) && !pitch.reaches_c3(i);
            Guide {
                key: profile.reference_key(i),
                hz: profile.reference_hz(i).unwrap_or_default(),
                reach_only,
                change: (affects[i] || reach_only).then(|| pitch.suggestion(i, profile, reach_only)),
            }
        });
        let mut panels = potential;
        for (i, panel) in panels.iter_mut().enumerate() {
            if let Err(reason) = survey_fit(pitch, i, profile) {
                *panel = reason;
            }
        }
        Comparison { panels, guides, total: self.detail.len() }
    }

    pub(super) fn duration_ms(&self) -> u64 {
        self.detail.len() as u64 * DETAIL_MS
    }

    pub(super) fn ready(&self) -> bool {
        (600..=4000).contains(&self.duration_ms()) && self.fixed.is_some()
    }

    fn cursor_at(&self, fraction: f32) -> usize {
        ((fraction.clamp(0., 1.) * self.detail.len() as f32) as usize)
            .min(self.detail.len().saturating_sub(1))
    }

    /// Read only the fitted targets. Scrubbing never constructs an audition
    /// or changes the protection mask, reviewed edit, or live instrument.
    pub(super) fn timeline(&self, ui: &mut Ui, cursor: &mut usize) {
        if self.detail.is_empty() {
            return;
        }
        *cursor = (*cursor).min(self.detail.len() - 1);
        ui.horizontal_wrapped(|ui| {
            ui.small("Silent preview · drag or step");
            if ui.add_enabled(*cursor > 0, egui::Button::new("Back 25 ms")).clicked() {
                *cursor -= 1;
            }
            if ui.add_enabled(*cursor + 1 < self.detail.len(), egui::Button::new("Next 25 ms")).clicked() {
                *cursor += 1;
            }
        });
        let (rect, hit) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(100.), 81.),
            egui::Sense::click_and_drag(),
        );
        let draw = ui.painter_at(rect);
        let left = rect.left() + 56.;
        let width = rect.right() - left;
        let step = width / self.detail.len() as f32;
        if let Some(pos) = hit.interact_pointer_pos() {
            *cursor = self.cursor_at((pos.x - left) / width);
        }
        draw.rect_filled(rect, 3., egui::Color32::from_gray(17));
        let colors = PANEL_COLORS;
        for (i, color) in colors.into_iter().enumerate() {
            let y = rect.top() + i as f32 * 27. + 25.;
            draw.text(egui::pos2(rect.left() + 4., y - 11.), egui::Align2::LEFT_CENTER,
                UNITS[i], egui::FontId::monospace(11.), color);
            draw.hline(left..=rect.right(), y, (1., egui::Color32::DARK_GRAY));
            for (j, (m, db)) in self.detail.iter().enumerate() {
                let height = 22. * (1. + mix_db(m, i, *db) as f32 / 40.).clamp(0., 1.);
                if height > 0. {
                    let x = left + step * (j as f32 + 0.5);
                    draw.vline(x, (y - height)..=y, (step * 0.86, color));
                }
            }
        }
        let x = left + step * (*cursor as f32 + 0.5);
        draw.vline(x, rect.y_range(), (1.5, egui::Color32::WHITE));
        let (m, db) = self.detail[*cursor];
        ui.horizontal_wrapped(|ui| {
            ui.monospace(format!("{} / {} ms", *cursor as u64 * DETAIL_MS, self.duration_ms()));
            if db <= -80. {
                ui.small("No voiced frame · layers attenuated");
            } else {
                for (i, color) in colors.into_iter().enumerate() {
                    ui.colored_label(color, format!("{} {:.0} dB", UNITS[i], mix_db(&m, i, db)));
                }
            }
        });
        ui.small("Taller bars indicate stronger layers before mixer limits. Time starts at the first voiced sound.");
    }

    #[cfg(test)]
    fn build(&self, live: &HardwarePatch, mode: Mode) -> Result<PresetFile, String> {
        self.build_timed(live, mode, None)
    }
    pub fn build_timed(
        &self,
        live: &HardwarePatch,
        mode: Mode,
        profile: Option<response::Model>,
    ) -> Result<PresetFile, String> {
        self.generate(live, mode, profile, None, &pitch::Plan::new(live, None))
    }
    /// Keep the exact reviewed control path, without taking ownership of
    /// any keys when the preset is recalled.
    pub(super) fn motion_copy(
        &self,
        live: &HardwarePatch,
        timing: Option<response::Model>,
        unit: Option<&individual::Profile>,
        name: &str,
        pitch: &pitch::Plan,
    ) -> Result<PresetFile, String> {
        let mut file = self.generate(live, Mode::Detail, timing, unit, pitch)?;
        let spec = file.trajectory.as_mut().ok_or("The recording has no movement to save. Analyze another part of it.")?;
        spec.audition_notes.clear();
        spec.release_notes_at_end = false;
        if spec.keyframes.iter().any(|k| !k.note_events.is_empty()) {
            return Err("A movement with test notes cannot be saved. Review the sound again.".into());
        }
        file.category = "Trajectory".into();
        file.description = format!("Find a Sound · {} · play your own keys", spec.name);
        file.name = if name.trim().is_empty() {
            if unit.is_some() { "WAV B my synth" } else { "WAV A standard" }.to_owned()
        } else {
            name.trim().to_owned()
        };
        spec.resolve(&file.patch).map_err(|e| e.to_string())?;
        Ok(file)
    }

    pub fn generate(
        &self,
        live: &HardwarePatch,
        mode: Mode,
        profile: Option<response::Model>,
        unit: Option<&individual::Profile>,
        pitch: &pitch::Plan,
    ) -> Result<PresetFile, String> {
        let unit = unit.filter(|_| !matches!(mode, Mode::Probe(_)));
        let profile = profile.filter(|_| mode != Mode::Fixed);

        let (steps, step_ms) = if mode == Mode::Detail {
            (&self.detail, DETAIL_MS)
        } else {
            (&self.steps, 50)
        };
        let count = steps.len();
        if !matches!(mode, Mode::Probe(_)) && !(600..=4000).contains(&(count as u64 * step_ms)) {
            return Err("Choose a longer voiced clip.".into());
        }
        let name = match mode {
            Mode::Motion => "WAV motion",
            Mode::Detail => "WAV fast detail",
            Mode::Fixed => "WAV fixed tone",
            Mode::Probe(i) => *["WAV filter LEFT", "WAV filter CENTER", "WAV filter RIGHT"]
                .get(i)
                .ok_or("Invalid panel")?,
        };
        let label = if profile.is_some() {
            format!("{name} · auto")
        } else {
            name.to_owned()
        };
        let label = if unit.is_some() {
            format!("{label} · my synth")
        } else {
            label
        };
        let name = label.as_str();
        let mut file = PresetFile::from_hardware(name, "Three panels aiming for one pitch", live);
        file.program_slot = None;
        let base = &file.patch;
        let mut home = PartialSemanticPatch::default();
        let mut events = vec![];
        let mut panel_keys = [0; 3];
        let off = if matches!(mode, Mode::Probe(_)) {
            4400
        } else {
            400 + count as u64 * step_ms
        };
        let total = off + 600;
        let mut cap = 0.29f32;
        for (i, panel_key) in panel_keys.iter_mut().enumerate() {
            if matches!(mode,Mode::Probe(j) if j!=i) {
                continue;
            }
            let p = &base.panels[i];
            let key = play_key(base, i, profile, (!matches!(mode, Mode::Probe(_))).then_some(pitch))?;
            cap = cap.min(base.mixer.channel_volume(i) * 0.58);
            *panel_key = key;
            for (time, action) in [(400, NoteAction::Hold), (off, NoteAction::Release)] {
                events.push(TrajectoryNoteEvent {
                    time_norm: time as f32 / total as f32,
                    notes: vec![key],
                    velocity: 48,
                    action,
                    panel: Some(i as u8 + 1),
                });
            }
            home.mixer_mut().set_volume(i, base.mixer.channel_volume(i));
            let h = home.panel_mut(i);
            h.reso_1 = Some(p.reso_1);
            h.reso_2 = Some(p.reso_2);
            h.reso_3 = Some(p.reso_3);
            h.reso_intensity = Some(p.reso_intensity);
            h.reso_mg2_mod_on = Some(p.reso_mg2_mod_on);
            h.cutoff = Some(p.cutoff);
            h.peak = (matches!(mode, Mode::Probe(_)) || p.peak <= 0.70).then_some(p.peak);
            h.expand = Some(p.expand);
            h.cutoff_mod_on = Some(p.cutoff_mod_on);
            h.em_attack = Some(p.em_attack);
            h.em_release = Some(p.em_release);
            h.em_sustain = Some(p.em_sustain);
        }
        let mut keys = vec![frame(0, total, home.clone())];
        if let Mode::Probe(i) = mode {
            // Isolate the selected filter. No level, resonator or note changes on other panels.
            let mut target = home.clone();
            target.mixer_mut().set_volume(i, cap.min(0.24));
            let panel = target.panel_mut(i);
            panel.peak = Some(0.);
            panel.expand = Some(0.);
            panel.cutoff_mod_on = Some(false);
            panel.reso_intensity = Some(0.);
            panel.reso_mg2_mod_on = Some(false);
            panel.em_attack = Some(0.22);
            panel.em_release = Some(0.22);
            panel.em_sustain = Some(0.95);
            panel.cutoff = Some(0.28);
            keys.push(frame(280, total, target.clone()));
            for n in 0..12 {
                let at = 750 + n * 300;
                target.panel_mut(i).cutoff = Some(if n % 2 == 0 { 0.75 } else { 0.28 });
                let mut step = frame(at, total, target.clone());
                if let Some(model) = profile {
                    let lead = if n % 2 == 0 {
                        model[i].open
                    } else {
                        model[i].close
                    };
                    // A step can only fire on the first tick after its boundary.
                    // Centre that quantisation interval about the requested time.
                    let half_tick = ps3300_midi::engine::TICK.as_secs_f32() * 500.;
                    step.time_norm = (at as f32 - lead - half_tick) / total as f32;
                }
                step.easing = EasingCurve::Step;
                keys.push(step);
            }
        } else {
            let fixed = self.fixed.ok_or("Missing reference")?;
            let moving = mode != Mode::Fixed;
            let surveyed: [_; 3] = std::array::from_fn(|i| unit.filter(|p| survey_fit(pitch, i, p).is_ok()));
            for (k, (fit, db)) in steps.iter().enumerate() {
                let m = if moving { fit } else { &fixed };
                let mut target = PartialSemanticPatch::default();
                for (i, &key) in panel_keys.iter().enumerate() {
                    let high = base.panels[i].peak > 0.70;
                    let cap = if high { cap.min(0.16) } else { cap };
                    let db = mix_db(m, i, *db);
                    target
                        .mixer_mut()
                        .set_volume(i, curves::volume_under(f64::from(cap), db) as f32);
                    let p = target.panel_mut(i);
                    [p.reso_1, p.reso_2, p.reso_3] = resonators(m, i, surveyed[i]).map(Some);
                    p.cutoff = Some(m.cutoff_on(i, key) as f32);
                    p.peak = (!high).then_some(0.);
                    p.expand = Some(0.);
                    p.cutoff_mod_on = Some(false);
                    p.reso_intensity = Some(if high { 0.70 } else { 1. });
                    p.reso_mg2_mod_on = Some(false);
                    p.em_attack = Some(0.22);
                    p.em_release = Some(0.22);
                    p.em_sustain = Some(0.95);
                }
                if k == 0 {
                    keys.push(frame(280, total, target.clone()));
                }
                keys.push(frame(400 + k as u64 * step_ms, total, target));
            }
        }
        if let Some(model) = profile
            && matches!(mode, Mode::Motion | Mode::Detail)
        {
            let voiced = keys.split_off(2);
            keys.extend(retime(&voiced, model, total));
        }
        let tail = keys.last().unwrap().patch_target.clone();
        keys.push(frame(off + 350, total, tail));
        keys.push(frame(total, total, home));
        let spec = TrajectorySpec {
            name: name.into(),
            duration_ms: total,
            keyframes: keys,
            audition_notes: events,
            release_notes_at_end: true,
        };
        spec.resolve(base).map_err(|e| e.to_string())?;
        file.trajectory = Some(spec);
        Ok(file)
    }
}
// Preserve the original time grid for mixer and resonators. Add each panel's
// shifted cutoff knots to that grid so even a one-frame peak survives.
fn retime(
    source: &[TrajectoryKeyframe],
    model: response::Model,
    total: u64,
) -> Vec<TrajectoryKeyframe> {
    let mut times: Vec<_> = source.iter().map(|f| f.time_norm).collect();
    let curves: [Vec<(f32, f32)>; 3] = std::array::from_fn(|i| {
        let mut prev = None;
        source
            .iter()
            .map(|f| {
                let v = f.patch_target.panel(i).unwrap().cutoff.unwrap();
                let advance = match prev {
                    Some(last) if v > last => model[i].open,
                    Some(last) if v < last => model[i].close,
                    _ => 0.,
                };
                prev = Some(v);
                let t = f.time_norm - advance / total as f32;
                times.push(t);
                (t, v)
            })
            .collect()
    });
    times.sort_by(f32::total_cmp);
    times.dedup();
    times
        .into_iter()
        .map(|t| {
            let k = source.partition_point(|f| f.time_norm <= t) - 1;
            let mut out = source[k].clone();
            let a = &source[k].patch_target;
            let b = &source[(k + 1).min(source.len() - 1)];
            let frac = if t > out.time_norm {
                (t - out.time_norm) / (b.time_norm - out.time_norm)
            } else {
                0.
            };
            out.time_norm = t;
            let mix = |v: Option<f32>, w: Option<f32>| v.zip(w).map(|(v, w)| v + (w - v) * frac);
            for (i, path) in curves.iter().enumerate() {
                let n = path.partition_point(|(at, _)| *at <= t) - 1;
                let (start, v) = path[n];
                let cutoff = path
                    .get(n + 1)
                    .map_or(v, |&(end, w)| v + (w - v) * (t - start) / (end - start));
                let p = out.patch_target.panel_mut(i);
                p.cutoff = Some(cutoff);
                if frac > 0. {
                    let next = b.patch_target.panel(i).unwrap();
                    p.reso_1 = mix(p.reso_1, next.reso_1);
                    p.reso_2 = mix(p.reso_2, next.reso_2);
                    p.reso_3 = mix(p.reso_3, next.reso_3);
                    let level = |target: &PartialSemanticPatch| {
                        let m = target.mixer.as_ref().unwrap();
                        [m.ch1_volume, m.ch2_volume, m.ch3_volume][i]
                    };
                    out.patch_target
                        .mixer_mut()
                        .set_volume(i, mix(level(a), level(&b.patch_target)).unwrap());
                }
            }
            out
        })
        .collect()
}
#[test]
fn shared_pitch_uses_the_physical_keys_for_notes_cutoff_and_timing_without_retuning() {
    use ps3300_core::codec::{Codec, ParamValue};
    use ps3300_core::safety::SafetyLimiter;
    use ps3300_midi::{WireLayout, timeline};
    let mut live = HardwarePatch::default();
    for p in &mut live.panels {
        p[pn::SG_SCALE as usize] = OctaveFootage::Ft8.encode(Codec::Selector(4));
    }
    live.panels[0][pn::SG_COARSE as usize] = 127; // +7 semitones
    live.panels[1][pn::SG_FINE as usize] = 0; // -100 cents
    live.panels[2][pn::TEMPERAMENT[0] as usize] = 127;
    live.panels[2][pn::TEMPERAMENT[11] as usize] = 127; // B now sounds at C
    let fit = learn(&[(Some([-5.; 28]), 0.); 32], [-5.; 28]);
    let expected = [53, 61, 59];
    for mode in [Mode::Fixed, Mode::Motion, Mode::Detail] {
        let file = fit.build(&live, mode).unwrap();
        let spec = file.trajectory.unwrap();
        let resolved = spec.resolve(&file.patch).unwrap();
        let first = if mode == Mode::Fixed { fit.fixed.unwrap() } else { fit.steps[0].0 };
        assert_eq!(spec.audition_notes.len(), 6);
        // Inspect the scheduled bytes too. A correct preview can still be
        // wrong after routing (one-based panels, zero-based MIDI channels).
        let layout = WireLayout { global_channel: 5, multi_channel: true };
        let sent = timeline::trajectory(spec.resolve(&file.patch).unwrap(), live.clone(), SafetyLimiter::default(), &layout);
        let mut notes = [Vec::new(), Vec::new(), Vec::new()];
        for (_, batch) in sent.wire(&layout) {
            for [status, key, value] in batch {
                let channel = usize::from(status & 15);
                match status & 0xf0 {
                    0x90 => notes[channel].push((key, value != 0)),
                    0x80 => notes[channel].push((key, false)),
                    0xb0 if channel < 3 => {
                        assert!(![pn::SG_SCALE, pn::SG_COARSE, pn::SG_FINE].contains(&key));
                        assert!(!pn::TEMPERAMENT.contains(&key));
                    }
                    0xb0 => assert_eq!(channel, 5),
                    _ => panic!("unexpected MIDI command {status}"),
                }
            }
        }
        assert_eq!(notes, expected.map(|key| vec![(key, true), (key, false)]));
        for (i, key) in expected.into_iter().enumerate() {
            let notes: Vec<_> = spec.audition_notes.iter().filter(|ev| ev.panel == Some(i as u8 + 1)).collect();
            assert_eq!(notes.len(), 2);
            assert_eq!(notes[0].notes, [key]);
            assert_eq!(notes[1].notes, [key]);
            assert_eq!(notes[0].action, NoteAction::Hold);
            assert_eq!(notes[1].action, NoteAction::Release);
            assert_eq!(spec.keyframes[2].patch_target.panel(i).unwrap().cutoff, Some(first.cutoff_on(i, key) as f32));
            for at in [0.2, 0.5, 1.] {
                let raw = resolved.sample(at).to_hardware(Default::default());
                for cc in [pn::SG_SCALE, pn::SG_COARSE, pn::SG_FINE].into_iter().chain(pn::TEMPERAMENT) {
                    assert_eq!(raw.panels[i][cc as usize], live.panels[i][cc as usize]);
                }
            }
        }
    }
    // A model at these transposed keys cannot have come from the step test.
    let timing = expected.map(|key| response::Panel { key, open: 8., close: 4., near: [20., 10.] });
    assert!(fit.build_timed(&live, Mode::Detail, Some(timing)).is_err());
    // Step tests still address one panel at its calibration key.
    let probe = fit.build(&live, Mode::Probe(0)).unwrap().trajectory.unwrap();
    assert!(probe.audition_notes.iter().all(|e| e.notes == [60]));
}

#[test]
fn motion_survey_follows_the_register_as_well_as_the_physical_keys() {
    use ps3300_core::codec::{Codec, ParamValue};
    let profile = &individual::motion_profile();
    let mut live = HardwarePatch::default();
    let goal = [-5.; 28];
    let mut fit = learn(&[(Some(goal), 0.); 32], goal);
    for (m, _) in fit.detail.iter_mut().chain(fit.steps.iter_mut()) {
        m.reso = [[0.55; 3]; 3];
    }
    fit.fixed.as_mut().unwrap().reso = [[0.55; 3]; 3];
    for scale in [OctaveFootage::Ft4, OctaveFootage::Ft2] {
        for panel in &mut live.panels {
            panel[pn::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
        }
        let mut plan = pitch::Plan::new(&live, None);
        plan.use_alternative();
        let expected = scale == OctaveFootage::Ft4;
        for i in 0..3 {
            assert_eq!(plan.key(i), Ok(48));
        }
        assert_eq!(fit.compare(&plan, profile).differs(), expected, "{scale:?}");
        if !expected {
            assert!(fit.compare(&plan, profile).panels.iter().all(|p| matches!(p, PanelFit::OtherPitch(cents) if *cents > 1100.)));
            assert!(fit.compare(&plan, profile).panel_label(0).contains("c vs survey"));
        }
        for mode in [Mode::Fixed, Mode::Motion, Mode::Detail] {
            let frames = |p| fit.generate(&live, mode, None, p, &plan).unwrap().trajectory.unwrap().keyframes;
            assert_eq!(frames(None) != frames(Some(profile)), expected);
        }
        let saved = |p| fit.motion_copy(&live, None, p, "", &plan).unwrap().trajectory.unwrap().keyframes;
        assert_eq!(saved(None) != saved(Some(profile)), expected);
        let timing = [response::Panel { key: 48, open: 8., close: 4., near: [20., 10.] }; 3];
        assert_eq!(check_comparison(&live, Some(timing), &plan).is_ok(), expected);
    }
}

/// A key used for filter timing is a separate constraint on any guide.
/// Recreate all register combinations with an independent fresh plan.
#[test]
fn survey_recovery_agrees_with_replanning_and_honours_filter_keys() {
    use ps3300_core::codec::{Codec, ParamValue};
    let goal = [-5.; 28];
    let mut fit = learn(&[(Some(goal), 0.); 24], goal);
    fit.set_survey_targets();
    let profile = individual::motion_profile();
    let mut steps = [0; 3];
    for mut registers in 0..64 {
        let mut fixture = HardwarePatch::default();
        for panel in &mut fixture.panels {
            let scale = OctaveFootage::ALL[registers % 4];
            registers /= 4;
            panel[pn::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
        }
        fixture.panels[1][pn::SG_FINE as usize] = 48;
        let plan = pitch::Plan::new(&fixture, None);
        let check = fit.compare(&plan, &profile);
        for (i, panel) in fixture.panels.iter_mut().enumerate() {
            let guide = &check.guides[i];
            if i == 2 && plan.key(i).is_ok() {
                assert!(check.suggestion(i).is_none(), "matching cannot help this band");
                continue;
            }
            let timing = |key| [response::Panel { key, open: 8., close: 4., near: [20., 10.] }; 3];
            assert!(guide.conflict(i, Some(timing(60))));
            assert!(!guide.conflict(i, Some(timing(48))));
            assert!(!guide.conflict(i, None));
            let advice = check.suggestion(i).expect("the other panels still need this one to reach C3").as_ref().unwrap();
            if let Some((_, to)) = advice.scale {
                panel[pn::SG_SCALE as usize] = to.encode(Codec::Selector(4));
                steps[i] += 1;
            }
            if let Some(cc) = advice.fine {
                panel[pn::SG_FINE as usize] = cc;
            }
        }
        let fresh = pitch::Plan::new(&fixture, None);
        assert!(check_comparison(&fixture, None, &fresh).is_ok());
        let after = fit.compare(&fresh, &profile);
        for i in 0..2 {
            assert_eq!(fresh.key(i), Ok(48));
            assert!(matches!(after.panels[i], PanelFit::Adjusted { .. }));
            assert_eq!(profile.pitch_difference(i, fresh.hz(i).unwrap()), Some(check.suggestion(i).unwrap().as_ref().unwrap().cents));
        }
    }
    assert_eq!(steps, [48, 48, 16]);
    // A shifted panel can reach C3 on another key. Its old filter
    // calibration still requires the physical key for that register.
    let mut shifted = HardwarePatch::default();
    shifted.panels[2][pn::SG_SCALE as usize] = OctaveFootage::Ft2.encode(Codec::Selector(4));
    shifted.panels[2][pn::SG_COARSE as usize] = 0;
    let plan = pitch::Plan::new(&shifted, None);
    let check = fit.compare(&plan, &profile);
    let right = &check.guides[2];
    assert!(right.reach_only && !right.conflict(2, None));
    let c3 = response::Panel { key: 48, open: 8., close: 4., near: [20., 10.] };
    assert!(right.conflict(2, Some([c3; 3])));
}

#[test]
fn comparison_predicts_the_exact_panels_and_frames_changed_in_the_generated_draft() {
    use ps3300_core::codec::{Codec, ParamValue};
    use serde_json::json;
    let mut live = HardwarePatch::default();
    for (i, scale) in [OctaveFootage::Ft4, OctaveFootage::Ft8, OctaveFootage::Ft4].into_iter().enumerate() {
        live.panels[i][pn::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
    }
    let panel = |gain| {
        let mut bands = [[660., gain]; 9];
        bands[1] = [1200., gain];
        json!({
            "reference":48, "bands":bands, "repeat":bands, "keys":[{
                "hz":131., "cents":0., "h2":0., "level":-20., "spread":0.
            }], "decay":[null,null,null], "decay_repeat":[null,null,null], "sources":["a","b"]
        })
    };
    let profile: individual::Profile = serde_json::from_value(json!({
        "version":1, "warmup":[], "panels":[panel(3.), panel(3.), panel(0.2)]
    })).unwrap();
    let goal = [-5.; 28];
    let mut fit = learn(&[(Some(goal), 0.); 24], goal);
    for (m, _) in &mut fit.detail {
        m.reso = [[0.2; 3]; 3];
    }
    let pitch = pitch::Plan::new(&live, None);
    assert!(!fit.compare(&pitch, &profile).differs());
    for (m, _) in &mut fit.detail[..10] {
        m.reso = [[0.55; 3]; 3];
    }
    let analysis = fit.compare(&pitch, &profile);
    assert!(analysis.differs());
    assert!(matches!(analysis.panels[0], PanelFit::Adjusted { frames: 10, peak, bands: [true, false, false] } if peak > 0. && peak <= 2.01));
    assert_eq!(analysis.panels[1], PanelFit::OtherKey { key: 60, reference: 48 });
    assert_eq!(analysis.panels[2], PanelFit::Standard);
    check_comparison(&live, None, &pitch).unwrap();
    let make = |unit| fit.generate(&live, Mode::Detail, None, unit, &pitch).unwrap().trajectory.unwrap();
    let (a, b) = (make(None), make(Some(&profile)));
    for (unit, original) in [(None, &a), (Some(&profile), &b)] {
        let file = fit.motion_copy(&live, None, unit, "  Glass  ", &pitch).unwrap();
        assert_eq!(file.name, "Glass");
        let saved = file.trajectory.unwrap();
        assert_eq!(saved.keyframes, original.keyframes);
        assert_eq!(saved.duration_ms, original.duration_ms);
        assert!(saved.audition_notes.is_empty() && !saved.release_notes_at_end);
    }
    for i in 0..3 {
        let changed = a.keyframes.iter().zip(&b.keyframes).skip(2).take(24)
            .filter(|(x, y)| x.patch_target.panel(i) != y.patch_target.panel(i)).count();
        assert_eq!(changed, [10, 0, 0][i]);
    }
    live.panels[1][pn::SG_SCALE as usize] = OctaveFootage::Ft2.encode(Codec::Selector(4));
    let err = check_comparison(&live, None, &pitch::Plan::new(&live, None)).unwrap_err();
    assert!(err.contains("CENTER"));
    assert_eq!(fit.build(&live, Mode::Detail).err(), Some(err));
    live.panels[1][pn::SG_SCALE as usize] = OctaveFootage::Ft8.encode(Codec::Selector(4));
    live.panels[1][pn::SG_COARSE as usize] = 127;
    assert_eq!(fit.compare(&pitch::Plan::new(&live, None), &profile).panels[1], PanelFit::OtherKey { key: 53, reference: 48 });
}

#[test]
fn step_through_a_local_wav_silently_with_all_panels_protected() {
    use egui_kittest::{Harness, kittest::Queryable};
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
    let (goal, _, frames) = ps3300_audio::wav::reference_detail(&path).unwrap();
    let mut finder = Finder { protect: [true; 3], ..Finder::default() };
    finder.reference.motion = learn(&frames, goal);
    assert!(finder.reference.motion.ready());
    let mut h = Harness::new_ui_state(
        |ui, f: &mut Finder| f.reference.motion.timeline(ui, &mut f.reference.cursor),
        finder,
    );
    for (label, step) in [("Next 25 ms", 1), ("Next 25 ms", 2), ("Back 25 ms", 1)] {
        h.get_by_label(label).click();
        h.run_steps(3);
        let f = h.state();
        assert_eq!(f.reference.cursor, step);
        assert_eq!(f.protect, [true; 3]);
        assert!(f.review.is_none());
    }
}

#[test]
fn timeline_uses_the_actual_detail_duration_and_never_overruns_the_last_frame() {
    let goal = [-5.; 28];
    let mut data = vec![(Some(goal), -6.); 25];
    data[9] = (None, -80.);
    data[11].1 = -18.;
    let mut fit = learn(&data, goal);
    assert_eq!(fit.duration_ms(), 625);
    assert!(fit.ready());
    assert_eq!(fit.cursor_at(-0.1), 0);
    assert_eq!(fit.cursor_at(0.5), 12);
    assert_eq!(fit.cursor_at(1.), 24);
    assert_eq!(fit.cursor_at(1.2), 24);
    for i in 0..3 {
        let (m, db) = fit.detail[9];
        assert!(mix_db(&m, i, db) <= -80.);
        let (m, db) = fit.detail[11];
        assert_eq!(mix_db(&m, i, db), m.under_db[i].min(0.) - 12.);
    }
    let live = HardwarePatch::default();
    let file = fit.build(&live, Mode::Detail).unwrap();
    let spec = file.trajectory.unwrap();
    assert_eq!(spec.duration_ms, fit.duration_ms() + 1000);
    fit.detail.truncate(24);
    assert!(fit.ready());
    fit.detail.truncate(23);
    // Twelve 50 ms steps hid a 575 ms detail path in the previous UI.
    assert!(!fit.ready());
    assert!(fit.build(&live, Mode::Detail).is_err());
}

#[test]
fn fixed_and_moving_hold_and_release_every_panel_and_restore() {
    use ps3300_core::codec::ParamValue;
    let mut orig = HardwarePatch::default();
    for i in 0..3 {
        orig.panels[i][pn::SG_SCALE as usize] =
            OctaveFootage::Ft4.encode(ps3300_core::codec::Codec::Selector(4));
    }
    orig.panels[2][pn::SG_SCALE as usize] =
        OctaveFootage::Ft16.encode(ps3300_core::codec::Codec::Selector(4));
    let goal = [-5.; 28];
    let data: Vec<_> = (0..80)
        .map(|i| {
            (
                Some(std::array::from_fn(|k| -(k as f32 - (i % 24) as f32).abs())),
                0.,
            )
        })
        .collect();
    let fit = learn(&data, goal);
    for i in 0..3 {
        let f = fit.build(&orig, Mode::Probe(i)).unwrap();
        let spec = f.trajectory.unwrap();
        assert_eq!(spec.audition_notes.len(), 2);
        assert!(
            spec.audition_notes
                .iter()
                .all(|e| e.panel == Some(i as u8 + 1))
        );
        let t = spec.resolve(&f.patch).unwrap();
        let cc = |ms: f32| {
            t.sample(ms / 5000.).to_hardware(Default::default()).panels[i][pn::DLPF_CUTOFF as usize]
        };
        assert_eq!(cc(749.9), 36);
        assert_eq!(cc(750.1), 95);
        assert_eq!(cc(1049.9), 95);
        assert_eq!(cc(1050.1), 36);
        for j in 0..3 {
            if i != j {
                assert_eq!(
                    t.sample(0.3).to_hardware(Default::default()).panels[j],
                    orig.panels[j]
                );
            }
        }
    }
    for (a, b) in fit.steps.iter().zip(fit.detail.iter().step_by(2)) {
        assert_eq!(a.0, b.0);
    }
    let fit = fit_path(&data, goal, false);
    for moving in [true, false] {
        let file = fit
            .build(&orig, if moving { Mode::Motion } else { Mode::Fixed })
            .unwrap();
        let spec = file.trajectory.unwrap();
        let t = spec.resolve(&file.patch).unwrap();
        assert_eq!(spec.audition_notes.len(), 6);
        assert!(
            spec.audition_notes
                .iter()
                .filter(|e| e.panel == Some(3))
                .all(|e| e.notes == [72])
        );
        let expected = if moving {
            fit.steps[0].0
        } else {
            fit.fixed.unwrap()
        };
        let cutoff = expected.cutoff_on(2, 72) as f32;
        assert_eq!(
            spec.keyframes[2]
                .patch_target
                .panel_3
                .as_ref()
                .unwrap()
                .cutoff,
            Some(cutoff)
        );
        let raw = t.sample(0.08).to_hardware(Default::default());
        assert_eq!(
            raw.panels[2][pn::DLPF_CUTOFF as usize],
            (cutoff * 127.).round() as u8
        );
        for i in 0..3 {
            assert_eq!(
                spec.audition_notes
                    .iter()
                    .filter(|e| e.panel == Some(i as u8 + 1))
                    .count(),
                2
            );
            assert!(t.sample(0.4).mixer.channel_volume(i) <= 0.30);
        }
        let raw = |at| t.sample(at).to_hardware(Default::default());
        assert_eq!(raw(1.), file.patch.to_hardware(Default::default()));
        assert_eq!(raw(0.2).panels != raw(0.6).panels, moving);
    }
}

#[test]
fn compensation_preserves_pitch_events_and_non_filter_anchors() {
    use ps3300_core::codec::ParamValue;
    let mut live = HardwarePatch::default();
    for p in &mut live.panels {
        p[pn::SG_SCALE as usize] =
            OctaveFootage::Ft4.encode(ps3300_core::codec::Codec::Selector(4));
    }
    let data: Vec<_> = (0..160)
        .map(|i| {
            (
                Some(std::array::from_fn(|k| -(k as f32 - (i % 20) as f32).abs())),
                -(i % 6) as f32,
            )
        })
        .collect();
    let fit = learn(&data, [-5.; 28]);
    let mut model = std::array::from_fn(|i| response::Panel {
        key: 48,
        open: 8. + i as f32,
        close: 4. + i as f32,
        near: [20., 10.],
    });
    for mode in [Mode::Motion, Mode::Detail, Mode::Fixed] {
        let a = fit.build(&live, mode).unwrap().trajectory.unwrap();
        let b = fit
            .build_timed(&live, mode, Some(model))
            .unwrap()
            .trajectory
            .unwrap();
        assert_eq!(a.audition_notes, b.audition_notes);
        assert_eq!(a.duration_ms, b.duration_ms);
        if mode == Mode::Fixed {
            assert_eq!(a.keyframes, b.keyframes);
            continue;
        }
        if mode == Mode::Detail {
            let file = fit.motion_copy(&live, Some(model), None, "", &pitch::Plan::new(&live, None)).unwrap();
            let saved: PresetFile = serde_json::from_str(&file.to_json()).unwrap();
            let spec = saved.trajectory.unwrap();
            assert_eq!(spec.keyframes, b.keyframes);
            assert!(spec.audition_notes.is_empty() && !spec.release_notes_at_end);
        }
        assert!(b.keyframes.len() > a.keyframes.len());
        for original in &a.keyframes {
            let actual = b
                .keyframes
                .iter()
                .find(|f| f.time_norm == original.time_norm)
                .unwrap();
            let mut copy = actual.patch_target.clone();
            for i in 0..3 {
                copy.panel_mut(i).cutoff = original.patch_target.panel(i).unwrap().cutoff;
            }
            assert_eq!(copy, original.patch_target);
        }
    }
    for (i, p) in model.iter().enumerate() {
        let spec = PathFit::default()
            .build_timed(&live, Mode::Probe(i), Some(model))
            .unwrap()
            .trajectory
            .unwrap();
        for (n, f) in spec.keyframes.iter().skip(2).take(12).enumerate() {
            let lead = if n % 2 == 0 { p.open } else { p.close };
            assert!((f.time_norm * 5000. - (750. + 300. * n as f32 - lead - 5.)).abs() < 0.001);
        }
    }
    model[1].key = 60;
    assert!(fit.build_timed(&live, Mode::Detail, Some(model)).is_err());
}

/// A repeatable single-panel assay. All changes go through the normal motion guard.
pub(super) fn survey(live: &HardwarePatch, i: usize) -> Result<PresetFile, String> {
    let mut file = PathFit::default().build_timed(live, Mode::Probe(i), None)?;
    let p = &file.patch.panels[i];
    let reference = match p.scale {
        OctaveFootage::Ft4 => 48,
        OctaveFootage::Ft16 => 72,
        _ => return Err("This survey uses the original 4' or 16' register.".into()),
    };
    let spec = file.trajectory.as_mut().ok_or("No probe")?;
    let mut home = spec.keyframes[0].patch_target.clone();
    home.panel_mut(i).em_decay = Some(p.em_decay);
    let mut base = spec.keyframes[1].patch_target.clone();
    // PEAK may sit between CCs. Inherit it throughout, including the return,
    // and keep the added resonator boost below the speaker saver threshold.
    home.panel_mut(i).peak = None;
    let high_peak = p.peak > 0.70;
    let cap = if high_peak { 0.16 } else { 0.23 };
    base.mixer_mut()
        .set_volume(i, (file.patch.mixer.channel_volume(i) * 0.45).min(cap));
    let a = base.panel_mut(i);
    a.peak = None;
    a.cutoff = Some(0.81);
    a.em_attack = Some(0.40);
    a.em_decay = Some(0.35);
    a.em_release = Some(0.4);
    a.em_sustain = Some(0.8);
    const TOTAL: u64 = 45000;
    let mut frames = vec![
        frame(0, TOTAL, home.clone()),
        frame(300, TOTAL, base.clone()),
    ];
    let mut events = vec![];
    for n in 0..63u64 {
        let on = 500 + n * 700;
        let key = if n < 49 { 48 + n as u8 } else { reference };
        if n >= 49 {
            let mut next = base.clone();
            let a = next.panel_mut(i);
            if (50..59).contains(&n) {
                // Sweep one band through three positions. Park the others high.
                let mut bands = [Some(1.); 3];
                bands[((n - 50) / 3) as usize] = Some([0.46, 0.60, 0.74][((n - 50) % 3) as usize]);
                [a.reso_1, a.reso_2, a.reso_3] = bands;
                a.reso_intensity = Some(if high_peak { 0.7 } else { 0.85 });
            } else if (59..62).contains(&n) {
                a.em_attack = Some(0.15);
                a.em_sustain = Some(0.);
                a.em_decay = Some([0.2, 0.4, 0.55][(n - 59) as usize]);
            }
            let mut k = frame(on - 110, TOTAL, next);
            k.easing = EasingCurve::Step;
            frames.push(k);
        }
        for (ms, action) in [(on, NoteAction::Hold), (on + 420, NoteAction::Release)] {
            events.push(TrajectoryNoteEvent {
                time_norm: ms as f32 / TOTAL as f32,
                notes: vec![key],
                velocity: 44,
                action,
                panel: Some(i as u8 + 1),
            });
        }
    }
    frames.push(frame(TOTAL - 300, TOTAL, base));
    frames.push(frame(TOTAL, TOTAL, home));
    spec.duration_ms = TOTAL;
    spec.name = format!("Survey · {} · 49 keys + tone tests", UNITS[i]);
    spec.keyframes = frames;
    spec.audition_notes = events;
    spec.resolve(&file.patch).map_err(|e| e.to_string())?;
    Ok(file)
}

#[test]
fn survey_isolated_pairs_and_restore() {
    use ps3300_core::codec::ParamValue;
    let mut live = HardwarePatch::default();
    for p in &mut live.panels {
        p[pn::SG_SCALE as usize] =
            OctaveFootage::Ft4.encode(ps3300_core::codec::Codec::Selector(4));
    }
    live.panels[0][40] = 116;
    for i in 0..3 {
        let f = survey(&live, i).unwrap();
        let spec = f.trajectory.unwrap();
        let t = spec.resolve(&f.patch).unwrap();
        assert_eq!(spec.audition_notes.len(), 126);
        for (n, pair) in spec.audition_notes.chunks_exact(2).enumerate() {
            assert_eq!(pair[0].action, NoteAction::Hold);
            assert_eq!(pair[1].action, NoteAction::Release);
            assert_eq!(pair[0].notes, pair[1].notes);
            if n < 49 {
                assert_eq!(pair[0].notes, [48 + n as u8]);
            }
            assert!(pair.iter().all(|e| e.panel == Some(i as u8 + 1)));
            let patch = t.sample(pair[0].time_norm);
            assert!(patch.mixer.channel_volume(i) <= 0.24);
            if i == 0 {
                assert_eq!(patch.to_hardware(Default::default()).panels[0][40], 116);
                assert!(
                    patch.mixer.channel_volume(0) < 0.17 && patch.panels[0].reso_intensity < 0.71
                );
            }
            for j in 0..3 {
                if i != j {
                    assert_eq!(patch.panels[j], f.patch.panels[j]);
                }
            }
        }
        assert_eq!(
            t.sample(1.).to_hardware(Default::default()),
            f.patch.to_hardware(Default::default())
        );
    }
}
