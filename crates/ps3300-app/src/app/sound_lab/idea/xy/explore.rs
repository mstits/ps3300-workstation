//! Silent, local inspection of a proposed layout. Never holds an engine handle.
use super::*;
use ps3300_core::atlas::{PanelSummary, summarize};

pub(super) struct Explore {
    state: SynthEngineState,
    position: Vec2,
    key: u8,
    rows: [PanelSummary; 3],
    changes: usize,
}

// Allocate whole percentage points by largest remainder so the labels
// always total 100. Only the display rounds, never the actual morph.
fn percentages(at: Vec2) -> [u8; 4] {
    let raw = ps3300_core::morph::corner_weights(at.x.into(), at.y.into()).map(|v| v * 100.);
    let mut points = raw.map(|v| v.floor() as u8);
    let mut order = [0, 1, 2, 3];
    order.sort_by(|&a, &b| raw[b].fract().total_cmp(&raw[a].fract()));
    let remaining = 100 - points.iter().sum::<u8>();
    for &i in order.iter().take(usize::from(remaining)) {
        points[i] += 1;
    }
    points
}

impl Point {
    // Compute only on explicit copy, from the frozen patch. Keep the export
    // limited to the same estimates and source labels shown in this review.
    pub(super) fn brief(&self) -> String {
        let rows = summarize(&SemanticPatch::from_hardware(&self.patch), self.key);
        let panels = rows.map(|row| {
            let p = row.physical;
            let outside: Vec<_> = row
                .extrapolated
                .into_iter()
                .filter(|k| matches!(k.as_str(), "cutoff_hz" | "em_attack_ms" | "em_release_ms"))
                .collect();
            serde_json::json!({
                "panel": row.name,
                "cutoff_hz": p.cutoff_hz.map(f64::round),
                "em_attack_ms": p.em_attack_ms.map(f64::round),
                "em_release_ms": p.em_release_ms.map(f64::round),
                "extrapolated": outside
            })
        });
        let data = serde_json::json!({
            "reference_key": self.key,
            "sources_abcd": self.sources,
            "weight_percent_abcd": percentages(self.at),
            "estimates": panels,
        });
        format!(
            "PS-3300 XY point (data only)\n{data}\nThese are knob estimates. The blend has not been measured. Empty means the starting sound. Weights describe position, not loudness.\nDescribe one unexpected three-panel variation. Keep one panel as an anchor and explain what to listen for. Planning only. No tool calls."
        )
    }
}

impl Explore {
    pub(super) fn new(pad: &Pad) -> Box<Self> {
        let mut state = SynthEngineState::default();
        state.live_patch = pad.live.clone();
        state.limiter = pad.limiter;
        state.corner_patches = std::array::from_fn(|i| {
            // Freeze even empty corners at the reviewed start sound. A later
            // performance can start from a different live patch.
            Some(
                pad.existing[i]
                    .as_ref()
                    .or_else(|| pad.source_patch(pad.selected[i]))
                    .unwrap_or(&pad.live)
                    .clone(),
            )
        });
        let position = Vec2::splat(0.5);
        state.morph_to(position.x, position.y);
        let key = 60;
        let rows = summarize(&state.semantic(), key);
        let changes = state.live_patch.diff(&pad.live).count();
        Box::new(Self {
            state,
            position,
            key,
            rows,
            changes,
        })
    }

    fn update(&mut self, at: Vec2, key: u8, live: &HardwarePatch) {
        if at == self.position && key == self.key {
            return;
        }
        if at != self.position {
            self.position = at;
            self.state.morph_to(at.x, at.y);
            self.changes = self.state.live_patch.diff(live).count();
        }
        self.key = key;
        self.rows = summarize(&self.state.semantic(), key);
    }

    fn keep(&self, pad: &mut Pad) -> bool {
        if pad.failed
            || pad.receipt.is_some()
            || pad.point.is_some()
            || pad.existing.iter().all(Option::is_some)
            || self.changes == 0
        {
            return false;
        }
        pad.point = Some(Box::new(Point {
            patch: self.state.live_patch.clone(),
            copied: false,
            at: self.position,
            key: self.key,
            sources: std::array::from_fn(|i| pad.source_name(i)),
            changes: self.changes,
        }));
        true
    }

    pub(super) fn show(&mut self, ui: &mut Ui, pad: &mut Pad) -> bool {
        ui.colored_label(VFD_CYAN, "XY MORPH   /   SILENT PREVIEW");
        ui.label(
            "Drag to see corner weights. Empty corners use the starting sound. No MIDI or audio.",
        );
        let mut at = self.position;
        let mut key = self.key;
        ui.horizontal_wrapped(|ui| {
            ui.label("Jump");
            for (i, name) in NAMES.into_iter().enumerate() {
                if ui.button(name).clicked() {
                    at = Vec2::new((i % 2) as f32, (i / 2) as f32);
                }
            }
            if ui.button("Center").clicked() {
                at = Vec2::splat(0.5);
            }
            let label = ui.label("Estimate key");
            ui.add(egui::DragValue::new(&mut key).range(48..=96))
                .labelled_by(label.id);
        });
        let height = if ui.ctx().content_rect().height() < 700. {
            117.
        } else {
            168.
        };
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), height),
            Sense::click_and_drag(),
        );
        let labels = rect.shrink(5.);
        let screen = rect.shrink2(Vec2::new(10., 29.));
        if (response.dragged() || response.clicked())
            && let Some(pos) = response.interact_pointer_pos()
        {
            at = ((pos - screen.min) / screen.size()).clamp(Vec2::ZERO, Vec2::splat(1.));
        }
        self.update(at, key, &pad.live);
        let pen = ui.painter();
        pen.rect_filled(rect, 4., VFD_BG);
        pen.rect_stroke(
            rect,
            4.,
            Stroke::new(1., VFD_CYAN.gamma_multiply(0.55)),
            StrokeKind::Inside,
        );
        for step in 1..4 {
            let t = step as f32 / 4.;
            let p = screen.min + screen.size() * t;
            let line = Stroke::new(1., SILK_DIM.gamma_multiply(0.3));
            pen.hline(screen.x_range(), p.y, line);
            pen.vline(p.x, screen.y_range(), line);
        }
        let point = screen.min + screen.size() * at;
        let beam = Stroke::new(1., KORG_ORANGE.gamma_multiply(0.6));
        pen.hline(screen.x_range(), point.y, beam);
        pen.vline(point.x, screen.y_range(), beam);
        let weights = percentages(at);
        for (i, (pos, align)) in [
            (labels.left_top(), Align2::LEFT_TOP),
            (labels.right_top(), Align2::RIGHT_TOP),
            (labels.left_bottom(), Align2::LEFT_BOTTOM),
            (labels.right_bottom(), Align2::RIGHT_BOTTOM),
        ]
        .into_iter()
        .enumerate()
        {
            let source = pad.source_name(i);
            let offset = Vec2::new(
                if i % 2 == 0 { 10. } else { -10. },
                if i < 2 { 4. } else { -4. },
            );
            pen.text(
                pos + offset,
                align,
                format!("{}  {source}  {}%", NAMES[i], weights[i]),
                FontId::monospace(12.),
                if weights[i] > 0 { VFD_CYAN } else { SILK_SOFT },
            );
        }
        pen.circle_filled(point, 6., KORG_ORANGE);
        pen.circle_stroke(point, 8., Stroke::new(1., SILK_SOFT));
        ui.monospace(format!(
            "X {:3.0}%    Y {:3.0}%    {} control changes",
            at.x * 100.,
            at.y * 100.,
            self.changes
        ));
        ui.label("Knob estimates    /    Cutoff, attack and release");
        for (i, row) in self.rows.iter().enumerate() {
            let reading = |field: &str, value: Option<f64>| {
                let suffix = if row.extrapolated.iter().any(|s| s == field) {
                    "*"
                } else {
                    " "
                };
                value.map_or_else(|| "    - ".to_owned(), |v| format!("{v:5.0}{suffix}"))
            };
            let p = &row.physical;
            let line = format!(
                "{:6} {}Hz  {}ms  {}ms  {}",
                UNITS[i],
                reading("cutoff_hz", p.cutoff_hz),
                reading("em_attack_ms", p.em_attack_ms),
                reading("em_release_ms", p.em_release_ms),
                if row.sounding { "" } else { "Muted" }
            );
            ui.colored_label(
                PANEL_COLORS[i],
                RichText::new(line).monospace(),
            );
        }
        ui.label("* Outside measured range. The key changes the estimate only.");
        let back = ui.horizontal_wrapped(|ui| {
            if pad.receipt.is_none() && !pad.failed && !pad.existing.iter().all(Option::is_some) {
                if pad.point.is_none() {
                    if ui.add_enabled(self.changes > 0, egui::Button::new("Keep point"))
                        .on_hover_text("Freeze this blend as an option for any free corner in this review.")
                        .on_disabled_hover_text("Move to a blend that changes the starting sound.")
                        .clicked() && self.keep(pad) { return true; }
                } else {
                    ui.label("Point kept in this layout.");
                }
            }
            ui.button("Back to layout").clicked()
        }).inner;
        egui::CollapsingHeader::new("Inspect control values")
            .show(ui, |ui| control_diff(ui, &self.state.live_patch, &pad.live));
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_xy_point_freezes_unrounded_mix_even_after_reassignment() {
        let engine = Engine::start(ps3300_midi::EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        let mut sketch = Sketch::new();
        sketch.pins[0] = Some(sketch.draft.clone());
        let mut pad = Pad::new(&sketch, &engine);
        let live = engine.live_patch();
        let mut view = Explore::new(&pad);
        let at = Vec2::new(0.812734, 0.198423);
        view.update(at, 67, &live);
        let exact = view.state.live_patch.clone();
        assert_ne!(exact, live);
        assert!(view.keep(&mut pad));
        view.update(Vec2::splat(0.25), 60, &live);
        assert!(!view.keep(&mut pad));
        pad.selected = [Pick::Empty, Pick::Empty, Pick::Point, Pick::Empty];
        let point = pad.point.as_ref().unwrap();
        assert_eq!(point.patch, exact);
        let brief = point.brief();
        let data: serde_json::Value = serde_json::from_str(brief.lines().nth(1).unwrap()).unwrap();
        assert_eq!(data["reference_key"], 67);
        assert_eq!(
            data["weight_percent_abcd"],
            serde_json::json!(percentages(at))
        );
        assert_eq!(
            data["sources_abcd"],
            serde_json::json!(["Live", "Pin 1", "Empty", "Empty"])
        );
        let rows = summarize(&SemanticPatch::from_hardware(&exact), 67);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(
                data["estimates"][i]["cutoff_hz"],
                serde_json::json!(row.physical.cutoff_hz.map(f64::round))
            );
        }
        assert_eq!(point.at, at);
        assert_eq!(point.key, 67);
        assert_eq!(point.sources, ["Live", "Pin 1", "Empty", "Empty"]);
        let mut state = engine.read(Clone::clone);
        pad.commit(&mut state, &engine, Action::Stage);
        assert_eq!(state.corner_patches, [None, None, Some(exact), None]);
        pad.commit(&mut state, &engine, Action::Undo);
        assert!(state.corner_patches.iter().all(Option::is_none));
        assert_eq!(state.live_patch, live);
        pad.failed = true;
        pad.point = None;
        assert!(!view.keep(&mut pad));
    }

    #[test]
    fn silent_xy_weights_always_sum_to_one_hundred() {
        assert_eq!(percentages(Vec2::ZERO), [100, 0, 0, 0]);
        assert_eq!(percentages(Vec2::splat(0.5)), [25; 4]);
        for y in 0..=100 {
            for x in 0..=100 {
                let at = Vec2::new(x as f32 / 100., y as f32 / 100.);
                let p = percentages(at);
                assert_eq!(p.iter().sum::<u8>(), 100);
                let raw = ps3300_core::morph::corner_weights(at.x.into(), at.y.into());
                for i in 0..4 {
                    assert!((f64::from(p[i]) - raw[i] * 100.).abs() < 1.);
                }
            }
        }
    }

    #[test]
    fn silent_xy_matches_the_real_pad_for_kept_empty_and_pinned_corners() {
        let engine = Engine::start(ps3300_midi::EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        engine.write(|s| {
            let original = s.live_patch.clone();
            s.live_patch.panels[1][usize::from(pn::DLPF_CUTOFF)] = 85;
            s.live_patch.mixer[usize::from(ps3300_core::cc::mixer::CH1_VOLUME)] = 12;
            s.capture_corner(2);
            s.live_patch = original;
        });
        let mut sketch = Sketch::new();
        sketch.pins[0] = Some(sketch.draft.clone());
        sketch.draft.text = "Shadow brass wide".into();
        sketch.pins[1] = Some(sketch.draft.clone());
        let mut pad = Pad::new(&sketch, &engine);
        pad.selected[0] = Pick::Empty;
        let mut view = Explore::new(&pad);
        let mut reference = engine.read(Clone::clone);
        pad.commit(&mut reference, &engine, Action::Stage);
        assert!(pad.receipt.is_some());
        let original = engine.live_patch();
        for y in 0..=8 {
            for x in 0..=8 {
                let at = Vec2::new(x as f32 / 8., y as f32 / 8.);
                reference.morph_to(at.x, at.y);
                view.update(at, 60, &original);
                assert_eq!(view.state.live_patch, reference.live_patch, "at {at:?}");
                assert_eq!(view.changes, reference.live_patch.diff(&original).count());
                view.update(at, 72, &original);
                assert_eq!(view.rows[0].cutoff_key, 72);
                assert_eq!(view.state.live_patch, reference.live_patch);
            }
        }
        assert_eq!(engine.live_patch(), original);
        assert!(engine.read(|s| s.xy_pos.is_none() && s.corner_patches[1].is_none()));
    }
}
