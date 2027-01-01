//! A frozen, silent XY layout. The UI submits one transaction after review.
mod explore;
use super::*;
use ps3300_core::state::CornerReceipt;

const NAMES: [&str; 4] = ["A", "B", "C", "D"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Empty,
    Live,
    Pin(usize),
    Point,
}

// Keep the actual morphed bytes. Rounded display coordinates and weights are
// never used to reconstruct a point or resolve a corner after reassignment.
struct Point {
    copied: bool,
    patch: HardwarePatch,
    at: Vec2,
    key: u8,
    sources: [String; 4],
    changes: usize,
}

struct Pin {
    patch: HardwarePatch,
    summary: String,
    changes: usize,
}

impl Pin {
    fn from_draft(draft: &Draft, live: &HardwarePatch) -> Option<Self> {
        let design = draft.design(&parse(&draft.text), live)?;
        // Use the ordinary single-idea preview path, including its byte whitelist.
        let preview = Lab {
            active: [true; 3],
            source: Some((String::new(), design.patch)),
            idea_source: Some(draft.modes()),
            width: design.width,
            ..Default::default()
        };
        let patch = preview.previewed(live);
        let changes = patch.diff(live).count();
        Some(Self {
            patch,
            summary: draft.summary(),
            changes,
        })
    }
}

pub(in crate::app::sound_lab) struct Pad {
    live: HardwarePatch,
    route: u64,
    panics: u64,
    generation: u64,
    existing: [Option<HardwarePatch>; 4],
    limiter: ps3300_core::safety::SafetyLimiter,
    inspect: Option<Box<explore::Explore>>,
    point: Option<Box<Point>>,
    trio: bool,
    pins: [Option<Pin>; 3],
    selected: [Pick; 4],
    receipt: Option<CornerReceipt>,
    failed: bool,
}

#[derive(Clone, Copy)]
pub(in crate::app::sound_lab) enum Action {
    Leave(PadOrigin),
    Stage,
    Undo,
}

impl Pad {
    pub(in crate::app::sound_lab) fn new(sketch: &Sketch, engine: &Engine) -> Box<Self> {
        Self::layout(engine, false, |live| {
            sketch
                .pins
                .each_ref()
                .map(|d| d.as_ref().and_then(|d| Pin::from_draft(d, live)))
        })
    }

    // Give one phrase contrasting time shapes. Compare the actual whitelisted
    // bytes so e.g. reversing one color never earns a duplicate slot.
    pub(super) fn trio(draft: &Draft, engine: &Engine) -> Box<Self> {
        Self::layout(engine, true, |live| {
            let mut pins: [Option<Pin>; 3] = [None, None, None];
            let mut count = 0;
            for (together, reverse, turn) in [
                (draft.together, false, 0),
                (!draft.together, false, 0),
                (false, true, 1),
                (false, false, 2),
                (false, false, 1),
            ] {
                let mut take = draft.clone();
                take.together = together;
                take.reverse ^= reverse;
                take.order.rotate_left(turn);
                let Some(pin) = Pin::from_draft(&take, live) else {
                    break;
                };
                if pins.iter().flatten().any(|old| old.patch == pin.patch) {
                    continue;
                }
                pins[count] = Some(pin);
                count += 1;
                if count == pins.len() {
                    break;
                }
            }
            pins
        })
    }

    fn layout(
        engine: &Engine,
        trio: bool,
        build: impl FnOnce(&HardwarePatch) -> [Option<Pin>; 3],
    ) -> Box<Self> {
        let route = engine.route_generation();
        let panics = engine.panic_count();
        let (live, generation, existing, limiter) = engine.read(|s| {
            (
                s.stopped_patch(),
                s.corner_generation(),
                s.corner_patches.clone(),
                s.limiter,
            )
        });
        let pins = build(&live);
        let mut selected = [Pick::Empty; 4];
        let mut free = (0..4).filter(|&i| existing[i].is_none());
        let mut usable = (0..3).filter(|&i| pins[i].is_some());
        if free.clone().count() > usable.clone().count()
            && let Some(i) = free.next()
        {
            selected[i] = Pick::Live;
        }
        for (slot, pin) in free.zip(&mut usable) {
            selected[slot] = Pick::Pin(pin);
        }
        Box::new(Self {
            live,
            route,
            panics,
            generation,
            existing,
            limiter,
            inspect: None,
            point: None,
            trio,
            pins,
            selected,
            receipt: None,
            failed: false,
        })
    }

    fn has_pin(&self) -> bool {
        self.selected
            .iter()
            .any(|x| matches!(x, Pick::Pin(_) | Pick::Point))
    }

    fn source_name(&self, i: usize) -> String {
        if self.existing[i].is_some() {
            return "Kept".into();
        }
        match self.selected[i] {
            Pick::Empty => "Empty".into(),
            Pick::Live => "Live".into(),
            Pick::Pin(n) => format!("{} {}", if self.trio { "Idea" } else { "Pin" }, n + 1),
            Pick::Point => "Point".into(),
        }
    }

    fn source_patch(&self, pick: Pick) -> Option<&HardwarePatch> {
        match pick {
            Pick::Empty => None,
            Pick::Live => Some(&self.live),
            Pick::Pin(n) => Some(&self.pins[n].as_ref().expect("available pin").patch),
            Pick::Point => Some(&self.point.as_ref().expect("kept point").patch),
        }
    }

    pub(in crate::app::sound_lab) fn commit(
        &mut self,
        state: &mut SynthEngineState,
        engine: &Engine,
        action: Action,
    ) {
        match action {
            Action::Stage => {
                if self.failed
                    || self.receipt.is_some()
                    || !self.has_pin()
                    || self.live != state.stopped_patch()
                    || self.limiter != state.limiter
                    || self.route != engine.route_generation()
                    || self.panics != engine.panic_count()
                {
                    self.failed = true;
                    return;
                }
                let added = self.selected.map(|pick| self.source_patch(pick).cloned());
                self.receipt = state.stage_corners(self.generation, added);
                self.failed = self.receipt.is_none();
                if !self.failed {
                    self.generation = state.corner_generation();
                }
            }
            Action::Undo => {
                if self.receipt.as_ref().is_some_and(|r| state.undo_staging(r)) {
                    self.generation = state.corner_generation();
                    self.receipt = None;
                } else {
                    self.failed = true;
                }
            }
            Action::Leave(_) => {}
        }
    }

    pub(in crate::app::sound_lab) fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        origin: PadOrigin,
    ) -> Option<Action> {
        let changed = self.route != engine.route_generation()
            || self.panics != engine.panic_count()
            || engine.read(|s| {
                self.generation != s.corner_generation()
                    || self.limiter != s.limiter
                    || self.live != s.stopped_patch()
            });
        if changed {
            ui.colored_label(
                WARN_ORANGE,
                "Frozen layout. The instrument or corners changed.",
            );
            if self.receipt.is_none() {
                self.failed = true;
            }
        }
        if let Some(mut inspect) = self.inspect.take() {
            if !inspect.show(ui, self) {
                self.inspect = Some(inspect);
            }
            return None;
        }
        let mut action = None;
        let staged = self.receipt.is_some();
        let kind = if self.trio { "Idea" } else { "Pin" };
        if origin == PadOrigin::MySynth {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Back to My synth").clicked() {
                    action = Some(Action::Leave(origin));
                }
                ui.colored_label(VFD_CYAN, "XY MORPH   /   SILENT LAYOUT");
            });
        } else {
            ui.colored_label(
                VFD_CYAN,
                if self.trio {
                    "XY MORPH   /   THREE WAYS"
                } else {
                    "XY MORPH   /   PINNED IDEAS"
                },
            );
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Explore XY")
                .on_hover_text("Inspect a silent copy of this layout.")
                .clicked()
            {
                self.inspect = Some(explore::Explore::new(self));
            }
            ui.label("Top row A and B. Bottom row C and D.");
        });
        ui.label("Live captures this sound. Empty follows the sound at the start of a morph.");
        ui.separator();
        for (i, choice) in self.selected.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(KORG_ORANGE, NAMES[i]);
                if self.existing[i].is_some() {
                    ui.label("Occupied · kept");
                } else if staged {
                    ui.label(match *choice {
                        Pick::Empty => "Left empty".to_string(),
                        Pick::Live => "Live".to_string(),
                        Pick::Pin(n) => format!("{kind} {}", n + 1),
                        Pick::Point => "Point".to_owned(),
                    });
                } else {
                    ui.selectable_value(choice, Pick::Empty, "Empty");
                    ui.selectable_value(choice, Pick::Live, "Live");
                    if self.point.is_some() {
                        ui.selectable_value(choice, Pick::Point, "Point");
                    }
                    for (n, pin) in self.pins.iter().enumerate() {
                        ui.add_enabled_ui(pin.is_some(), |ui| {
                            ui.selectable_value(choice, Pick::Pin(n), format!("{kind} {}", n + 1));
                        });
                    }
                }
            });
        }
        ui.separator();
        if let Some(point) = &mut self.point {
            let label = format!(
                "Point   X {:.1}%   Y {:.1}%   /   {} changes",
                point.at.x * 100.,
                point.at.y * 100.,
                point.changes
            );
            egui::CollapsingHeader::new(RichText::new(label).color(AGENT_AMBER))
                .id_salt("xy-point-diff")
                .show(ui, |ui| {
                    ui.label(format!("Reference key {} · original layout", point.key));
                    control_diff(ui, &point.patch, &self.live);
                });
            ui.monospace(format!(
                "From   A {}   B {}   C {}   D {}",
                point.sources[0], point.sources[1], point.sources[2], point.sources[3]
            ));
            let forget = ui.horizontal_wrapped(|ui| {
                if ui.button("Copy point brief")
                    .on_hover_text("Copy corner labels, weights, key and three panel estimates for a chat. No idea text or reply access.")
                    .clicked() {
                    ui.ctx().copy_text(point.brief());
                    point.copied = true;
                }
                if point.copied {
                    ui.colored_label(AGENT_AMBER, "Copied for chat");
                }
                !staged && ui.add_enabled(!self.selected.contains(&Pick::Point), egui::Button::new("Forget point"))
                    .on_disabled_hover_text("Unassign Point from every corner first.")
                    .clicked()
            }).inner;
            if forget {
                self.point = None;
            } else if !staged && !self.selected.contains(&Pick::Point) {
                ui.label("Select Point in a free row above to include this mix.");
            }
        }
        for (i, pin) in self.pins.iter().enumerate() {
            if let Some(pin) = pin {
                let label = format!("{kind} {}   /   {} control changes", i + 1, pin.changes);
                egui::CollapsingHeader::new(RichText::new(label).color(VFD_CYAN))
                    .id_salt(("xy-pin-diff", i))
                    .show(ui, |ui| control_diff(ui, &pin.patch, &self.live));
                ui.label(&pin.summary);
            }
        }
        if self.failed {
            ui.colored_label(WARN_ORANGE, if staged { "Undo refused. The corners changed." } else { "Nothing staged. Check the panel, corners and speaker saver, then reopen this review." });
        } else if staged {
            ui.colored_label(VFD_CYAN, "Staged silently. Open XY Morph to play.");
            ui.label("Leaving this layout ends Undo staging.");
            if ui.button("Undo staging").clicked() {
                action = Some(Action::Undo);
            }
        } else {
            if self.existing.iter().all(Option::is_some) {
                ui.colored_label(
                    WARN_ORANGE,
                    "All corners occupied. Existing sounds are protected.",
                );
            } else if self.point.is_none() && self.pins.iter().all(Option::is_none) {
                ui.colored_label(
                    WARN_ORANGE,
                    "In Sound idea, choose Glass into velvet, then Pin idea.",
                );
            } else if self.trio {
                ui.label(
                    "Temporary ideas. Your pins stay as they are. Expand an idea to inspect edits.",
                );
            } else {
                ui.label("Expand a pin to inspect edits. Staging leaves the live panel and programs untouched.");
            }
            if ui
                .add_enabled(self.has_pin(), egui::Button::new("Stage selected corners"))
                .clicked()
            {
                action = Some(Action::Stage);
            }
        }
        let ideas = match origin {
            PadOrigin::Ideas => "Back to ideas",
            PadOrigin::MySynth => "Open Sound idea",
        };
        if ui.button(ideas).clicked() {
            action = Some(Action::Leave(PadOrigin::Ideas));
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trio_is_distinct_and_anchored_and_never_takes_an_occupied_corner() {
        let engine = Engine::start(ps3300_midi::EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        engine.write(|s| s.capture_corner(2));
        let live = engine.live_patch();
        for text in ["Fog", "Glass into velvet", "Shadow wood brass wide"] {
            for anchor in [None, Some(0), Some(1), Some(2)] {
                for together in [false, true] {
                    let draft = Draft {
                        text: text.into(),
                        anchor,
                        together,
                        ..Default::default()
                    };
                    let pad = Pad::trio(&draft, &engine);
                    assert!(matches!(
                        pad.selected,
                        [Pick::Pin(0), Pick::Pin(1), Pick::Empty, Pick::Pin(2)]
                    ));
                    let patches = pad.pins.each_ref().map(|p| &p.as_ref().unwrap().patch);
                    assert_eq!(*patches[0], Pin::from_draft(&draft, &live).unwrap().patch);
                    for (i, patch) in patches.iter().enumerate() {
                        assert_ne!(*patch, patches[(i + 1) % 3]);
                        assert_eq!(patch.mixer, live.mixer);
                        if let Some(n) = anchor {
                            assert_eq!(patch.panels[n], live.panels[n]);
                        }
                    }
                }
            }
        }
        let excluded = Draft {
            text: "not glass".into(),
            ..Default::default()
        };
        assert!(!Pad::trio(&excluded, &engine).has_pin());
        assert_eq!(engine.live_patch(), live);
        assert!(engine.read(|s| s.corner_patches.iter().flatten().count() == 1));
    }

    #[test]
    fn anchored_panel_keeps_every_byte_in_wide_pins_and_macro_edits() {
        let mut live = HardwarePatch::default();
        for i in 0..3 {
            live.panels[i] = std::array::from_fn(|j| j as u8);
            for together in [true, false] {
                let draft = Draft {
                    text: "Shadow brass wide".into(),
                    anchor: Some(i),
                    together,
                    ..Default::default()
                };
                let pin = Pin::from_draft(&draft, &live).unwrap();
                assert_eq!(pin.patch.panels[i], live.panels[i]);
                assert_ne!(pin.patch, live);
                let lab = Lab {
                    active: [true; 3],
                    source: Some(("Pin".into(), SemanticPatch::from_hardware(&pin.patch))),
                    idea_source: Some(draft.modes()),
                    width: 12.,
                    rise: 0.25,
                    cutoff: 0.15,
                    ..Default::default()
                };
                assert_eq!(lab.previewed(&live).panels[i], live.panels[i]);
            }
        }
    }

    #[test]
    fn stale_pin_plans_leave_even_uncontested_slots_untouched() {
        let engine = Engine::start(ps3300_midi::EngineConfig {
            midi_enabled: false,
            ..Default::default()
        });
        let mut sketch = Sketch::new();
        sketch.pins[0] = Some(sketch.draft.clone());
        for scenario in 0..4 {
            let mut pad = Pad::new(&sketch, &engine);
            assert!(pad.has_pin());
            engine.write(|state| {
                match scenario {
                    0 => state.live_patch.panels[0][74] ^= 1,
                    1 => pad.route = pad.route.wrapping_add(1),
                    2 => state.limiter.speaker_saver = !state.limiter.speaker_saver,
                    _ => state.capture_corner(3),
                }
                let before = state.corner_patches.clone();
                pad.commit(state, &engine, Action::Stage);
                assert!(pad.failed && pad.receipt.is_none());
                assert_eq!(state.corner_patches, before);
            });
        }
    }
}
