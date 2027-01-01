//! Compose saved single-panel settings without reloading a take's entire patch.
use super::*;
use ps3300_core::semantic::PanelParams;

pub(super) struct Layer {
    pub(super) knobs: PanelParams,
    pub(super) label: String,
    source: usize,
    key: u8,
    hold_ms: u64,
    centroid_hz: f32,
    attack_ms: f32,
    evidence: String,
    suggested: bool,
}

// Only the controls that a full-blend layer actually imports. Repeated
// measurements and differences in pitch, mixer or metadata do not add a voice.
pub(super) fn shape(knobs: &PanelParams) -> [u8; 6] {
    let mut row = [0; 128];
    knobs.write_row(&mut row);
    [
        pn::DLPF_CUTOFF,
        pn::DLPF_EXPAND,
        pn::EM_ATTACK,
        pn::EM_DECAY,
        pn::EM_SUSTAIN,
        pn::EM_RELEASE,
    ]
    .map(|cc| row[usize::from(cc)])
}

impl Layer {
    pub(super) fn reading(e: &AtlasEntry) -> Option<(usize, f32, f32)> {
        let x = e.explored.as_ref()?;
        let src = source_unit(x)?;
        let d = &x.descriptors;
        if d.verdict != "ok" {
            return None;
        }
        let hz = d.centroid_hz?;
        let ms = d.attack_ms?;
        if !hz.is_finite() || hz <= 0. || !ms.is_finite() || ms < 0. {
            return None;
        }
        Some((src, hz, ms))
    }

    fn from_take(e: &AtlasEntry) -> Option<Self> {
        let (src, hz, ms) = Self::reading(e)?;
        let x = e.explored.as_ref()?;
        Some(Self {
            knobs: e.knobs.panels[src],
            suggested: false,
            source: src,
            key: x.key,
            hold_ms: x.hold_ms,
            centroid_hz: hz,
            attack_ms: ms,
            label: format!("← {} #{}   {:.0} Hz / {:.0} ms", UNITS[src], x.take, hz, ms),
            evidence: format!(
                "{} · key {} · {} ms hold\n{} · {}\nMeasurements describe the original take.",
                x.region, x.key, x.hold_ms, e.patch_name, e.id
            ),
        })
    }
}

#[derive(Default)]
pub(super) struct Layers {
    pub(super) building: bool,
    next: Option<usize>,
    slots: [Option<Layer>; 3],
}

impl Layers {
    pub(super) fn any(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    pub(super) fn at(&self, i: usize) -> Option<&Layer> {
        self.slots[i].as_ref()
    }

    // Explicit allowlist. Never copy atlas strings, identifiers or a full patch
    // into a brief, even when the musician includes the measurements.
    pub(super) fn readings(&self) -> Vec<serde_json::Value> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| {
                let layer = slot.as_ref()?;
                Some(serde_json::json!({
                    "destination": UNITS[i],
                    "varied_panel": UNITS[layer.source],
                    "key": layer.key,
                    "hold_ms": layer.hold_ms,
                    "centroid_hz": layer.centroid_hz,
                    "attack_ms": layer.attack_ms,
                }))
            })
            .collect()
    }

    pub(super) fn put(&mut self, e: &AtlasEntry) {
        let Some(i) = self.next else { return };
        let Some(layer) = Layer::from_take(e) else {
            return;
        };
        self.slots[i] = Some(layer);
        self.next = (1..=3)
            .map(|step| (i + step) % 3)
            .find(|&j| self.slots[j].is_none());
    }

    pub(super) fn accepts(&self, e: &AtlasEntry) -> bool {
        !self.building || (self.next.is_some() && Layer::reading(e).is_some())
    }

    // At most four listed matches or twelve takes in a measured run. Keep
    // only indices and the six imported bytes while browsing. The actual
    // selection and its historical evidence are frozen on explicit click.
    fn suggestions(&self, listed: &[AtlasEntry]) -> [Option<usize>; 3] {
        let mut seen = self
            .slots
            .each_ref()
            .map(|s| s.as_ref().map(|l| shape(&l.knobs)));
        let mut picks = [None; 3];
        let mut count = 0;
        for (index, entry) in listed.iter().enumerate() {
            let Some(empty) = seen.iter().position(Option::is_none) else {
                break;
            };
            let Some((source, _, ms)) = Layer::reading(entry) else {
                continue;
            };
            let bytes = shape(&entry.knobs.panels[source]);
            if seen.contains(&Some(bytes)) {
                continue;
            }
            seen[empty] = Some(bytes);
            picks[count] = Some((index, ms));
            count += 1;
        }
        // Stable by match rank on equal attacks. The historical attack
        // belongs to the whole source take, never the unmeasured combination.
        picks[..count].sort_by(|a, b| a.unwrap().1.total_cmp(&b.unwrap().1));
        let mut chosen = picks.into_iter().flatten();
        std::array::from_fn(|i| {
            if self.slots[i].is_none() {
                chosen.next().map(|(n, _)| n)
            } else {
                None
            }
        })
    }

    fn fill(&mut self, listed: &[AtlasEntry]) {
        for (i, pick) in self.suggestions(listed).into_iter().enumerate() {
            if let Some(index) = pick
                && let Some(mut layer) = Layer::from_take(&listed[index])
            {
                layer.suggested = true;
                self.slots[i] = Some(layer);
            }
        }
        self.next = self.slots.iter().position(Option::is_none);
    }

    fn undo_fill(&mut self) {
        for slot in &mut self.slots {
            if slot.as_ref().is_some_and(|l| l.suggested) {
                *slot = None;
            }
        }
        self.next = self.slots.iter().position(Option::is_none);
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, listed: &[AtlasEntry]) -> bool {
        let mut review = false;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.building, false, "One take");
            if ui
                .selectable_value(&mut self.building, true, "Build layers")
                .clicked()
                && self.next.is_none()
            {
                self.next = self.slots.iter().position(Option::is_none);
            }
            if self.building {
                let any = self.slots.iter().any(Option::is_some);
                review = ui
                    .add_enabled(any, egui::Button::new("Review layers"))
                    .clicked();
                if ui
                    .add_enabled(any, egui::Button::new("Clear layers"))
                    .clicked()
                {
                    self.slots = Default::default();
                    self.next = Some(0);
                }
            }
        });
        if self.building {
            if self.slots.iter().flatten().any(|l| l.suggested) {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("Undo fill")
                        .on_hover_text(
                            "Remove only the suggestions you have kept. Manual choices stay.",
                        )
                        .clicked()
                    {
                        self.undo_fill();
                    }
                    ui.label("+ Suggested from original take measurements.");
                });
            } else {
                let full = self.slots.iter().all(Option::is_some);
                let count = if full {
                    0
                } else {
                    self.suggestions(listed).iter().flatten().count()
                };
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(count > 0, egui::Button::new("Fill gaps"))
                        .on_hover_text("Use distinct filters and envelopes from the nearest listed takes. Fill empty panels from fastest to slowest measured attack.")
                        .on_disabled_hover_text(if full { "Remove a layer to free a destination." } else { "No distinct single-panel settings in the listed takes. Move the target or change filters." })
                        .clicked()
                    {
                        self.fill(listed);
                    }
                    if full {
                        ui.label("All panels assigned");
                    } else {
                        ui.label(format!("New layers available   /   {count}"));
                    }
                });
            }
            egui::Grid::new("atlas-layers")
                .spacing([8., 2.])
                .show(ui, |ui| {
                    for (i, slot) in self.slots.iter_mut().enumerate() {
                        if ui
                            .selectable_label(self.next == Some(i), UNITS[i])
                            .on_hover_text("Choose the destination for the next take")
                            .clicked()
                        {
                            self.next = Some(i);
                        }
                        if let Some(layer) = slot {
                            if layer.suggested {
                                ui.colored_label(
                                    AGENT_AMBER,
                                    RichText::new(format!("+ {}", layer.label)).monospace(),
                                )
                                .on_hover_text(&layer.evidence);
                            } else {
                                ui.monospace(&layer.label).on_hover_text(&layer.evidence);
                            }
                            if ui.small_button("Remove").clicked() {
                                *slot = None;
                                self.next = Some(i);
                            }
                        } else {
                            ui.colored_label(SILK_SOFT, "Keep live");
                        }
                        ui.end_row();
                    }
                });
            let hint = match self.next {
                Some(i) => format!("Choose a take for {}. Single-panel moves only.", UNITS[i]),
                None => "Choose a destination to replace a layer, or review.".to_owned(),
            };
            ui.colored_label(VFD_CYAN, hint);
        }
        review
    }
}

impl Lab {
    pub(super) fn review_layers(&mut self) {
        if !self.layers.slots.iter().any(Option::is_some) {
            return;
        }
        // Empty destinations are excluded by Envelope::Keep even if reselected.
        let mut patch = SemanticPatch::default();
        self.clear();
        let mut modes = [Envelope::Keep; 3];
        for (i, layer) in self.layers.slots.iter().enumerate() {
            self.active[i] = layer.is_some();
            if let Some(layer) = layer {
                patch.panels[i] = layer.knobs;
                modes[i] = Envelope::Full;
            }
        }
        self.idea_source = Some(modes);
        self.source = Some(("Map layers · cutoff + envelopes".into(), patch));
        self.page = Page::Panels;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ps3300_core::atlas::{Descriptors, Explored};

    pub(in crate::app::sound_lab) fn take() -> AtlasEntry {
        let mut knobs = SemanticPatch::from_hardware(&HardwarePatch::default());
        knobs.panels[2].cutoff = 0.31;
        knobs.panels[2].expand = 0.18;
        let point = Explored {
            region: "Amber".into(),
            run_started_unix_ms: 8,
            take: 2,
            key: 57,
            hold_ms: 400,
            moved: [("panel_3.cutoff".into(), 0.31)].into(),
            descriptors: Descriptors {
                verdict: "ok".into(),
                centroid_hz: Some(720.),
                attack_ms: Some(18.),
                ..Default::default()
            },
        };
        let mut e = AtlasEntry::explored(point, "Strings", knobs, None, [None; 3], 1003).unwrap();
        e.id = "saved-2".into();
        e
    }

    #[test]
    fn fill_uses_distinct_imported_bytes_then_sorts_by_original_attack() {
        let make = |cutoff, ms| {
            let mut e = take();
            e.knobs.panels[2].cutoff = cutoff;
            e.explored.as_mut().unwrap().descriptors.attack_ms = Some(ms);
            e
        };
        let mut duplicate = make(0.31001, 1.);
        duplicate.knobs.panels[2].fine_cents = 50.;
        let mut bad = make(0.6, 2.);
        bad.explored.as_mut().unwrap().moved.clear();
        let listed = [
            make(0.31, 300.),
            duplicate,
            bad,
            make(0.55, 5.),
            make(0.77, 5.),
            make(0.9, 0.),
        ];
        let mut layers = Layers::default();
        assert_eq!(layers.suggestions(&listed), [Some(3), Some(4), Some(0)]);
        layers.next = Some(1);
        layers.put(&listed[0]);
        layers.fill(&listed);
        assert_eq!(
            layers
                .readings()
                .iter()
                .map(|v| v["attack_ms"].as_f64().unwrap())
                .collect::<Vec<_>>(),
            [5., 300., 5.]
        );
        assert_eq!(layers.next, None);
        layers.next = Some(2);
        layers.put(&listed[5]);
        layers.undo_fill();
        assert_eq!(layers.next, Some(0));
        assert_eq!(layers.at(1).unwrap().attack_ms, 300.);
        assert_eq!(layers.at(2).unwrap().attack_ms, 0.);
        assert_eq!(layers.suggestions(&listed[..3]), [None; 3]);
    }

    #[test]
    fn ambiguous_or_bad_takes_cannot_displace_a_selection() {
        let mut layers = Layers {
            building: true,
            next: Some(1),
            ..Default::default()
        };
        layers.put(&take());
        assert_eq!(layers.next, Some(2));
        layers.next = Some(1);
        for i in 0..5 {
            let mut bad = take();
            bad.id = "wrong".into();
            let x = bad.explored.as_mut().unwrap();
            match i {
                0 => x.moved.clear(),
                1 => {
                    x.moved.insert("panel_2.cutoff".into(), 0.9);
                }
                2 => x.descriptors.verdict = "silent".into(),
                3 => x.descriptors.centroid_hz = Some(f32::NAN),
                _ => x.descriptors.attack_ms = None,
            }
            assert!(!layers.accepts(&bad));
            layers.put(&bad);
            assert_eq!(layers.next, Some(1));
            assert!(
                layers.slots[1]
                    .as_ref()
                    .unwrap()
                    .evidence
                    .contains("saved-2")
            );
        }
    }

    #[test]
    fn partial_review_keeps_unassigned_bytes_and_freezes_the_selected_knobs() {
        let mut lab = Lab::default();
        lab.layers.next = Some(0);
        let mut original = take();
        lab.layers.put(&original);
        original.knobs.panels[2].cutoff = 0.95;
        lab.width = 9.;
        lab.cutoff = -0.25;
        lab.review_layers();
        assert_eq!(lab.active, [true, false, false]);
        lab.active = [true; 3];
        let mut live = HardwarePatch::default();
        live.panels[1][127] = 91;
        let patch = lab.previewed(&live);
        assert_eq!(patch.panels[0][usize::from(pn::DLPF_CUTOFF)], 39);
        assert_eq!(patch.panels[1..], live.panels[1..]);
        assert_eq!(patch.mixer, live.mixer);
        assert_eq!(patch.virtual_cables, live.virtual_cables);
        lab.clear();
        assert_eq!(lab.previewed(&live), live);
    }
}
