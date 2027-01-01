//! Hanging patch-cord overlay: jack registry, drag to plan, right-click to
//! remove a drawing, click to review a physical cord, and catenary-like
//! cubic Bezier rendering on a layer above the panels.

use std::collections::HashMap;

use eframe::egui::{self, Color32, Id, LayerId, Order, Pos2, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use eframe::epaint::CubicBezierShape;
use ps3300_core::cables::{JackId, VirtualCable};


#[derive(Debug, Clone, PartialEq)]
pub enum CableAction {
    Connect(VirtualCable),
    UnplugJack(JackId),
    ShowPlan(JackId),
    /// A hand patch dropped on a jack was invalid; the message says why and is
    /// shown to the user without taking the synth from an agent.
    DropRefused(String),
}

pub struct CableBay {
    /// Where each jack sits on screen, and its scaled socket radius (the drop
    /// tolerance floor grows with it, so a big panel still takes a wide drop).
    jacks: HashMap<JackId, (Pos2, f32)>,
    drag_from: Option<JackId>,
    /// Jack whose routes the player is checking. Other cords remain visible.
    pub review_jack: Option<JackId>,
    /// Cord opacity, 0.2 to 0.85.
    pub opacity: f32,
}

impl Default for CableBay {
    fn default() -> Self {
        Self { jacks: HashMap::new(), drag_from: None, review_jack: None, opacity: 0.85 }
    }
}

/// Label of the HUD tick box next to each cord. The cords are analog: the
/// app cannot patch them, so the box records a step done by hand.
pub const PLUGGED_LABEL: &str = "I plugged it in";
pub const PLUGGED_HELP: &str =
    "Plug both ends into the PS-3300, then tick. The tick is your record. USB cannot verify it.";

/// "FROM -> TO", as the HUD, the notices and the jack tooltips print a cord.
pub fn cable_route(c: &VirtualCable) -> String {
    format!("{} -> {}", c.from.label(), c.to.label())
}

/// Old drags inserted "Patched by hand" automatically. Keep the saved
/// note intact, but don't present that text as physical evidence.
pub fn cable_label(c: &VirtualCable) -> String {
    match c.purpose.as_str() {
        "" | "Patched by hand" => cable_route(c),
        purpose => format!("{}  {purpose}", cable_route(c)),
    }
}

/// Explain a drawn route from the editor settings. No jack reports a
/// connection, and the internal MG controls only apply on the same panel.
pub fn cord_hint(c: &VirtualCable, panels: &[[u8; 128]; 3]) -> String {
    use ps3300_core::cc::panel as pn;
    use JackId::*;
    let Some(p @ 1..=3) = c.to.panel() else {
        return "Check both plugs on the instrument. No audio check for this input.".into();
    };
    let knobs = &panels[usize::from(p - 1)];
    let v = |cc: u8| knobs[usize::from(cc)];
    let modulation = |name: &str, switch, amount| {
        let on = v(switch) >= 64;
        let level = v(amount);
        let cue = match (on, level) {
            (false, 0) => "Turn it on and raise EXT gradually.",
            (false, _) => "Check EXT before switching on.",
            (true, 0) => "Raise EXT gradually.",
            _ => "Check the source is moving.",
        };
        let state = if on { "on" } else { "off" };
        format!("{name} modulation {state} · EXT {level} / 127. {cue}")
    };
    let panel = ["LEFT", "CENTER", "RIGHT"][usize::from(p - 1)];
    let mut hint = match c.to {
        ExtFreqControl(_) => modulation("Pitch", pn::SG_MOD_ON, pn::SG_MOD_EXT),
        ExtCutoffControl(_) => modulation("Cutoff", pn::DLPF_MOD_ON, pn::DLPF_MOD_EXT),
        ExtPeakFreqControl(_) => format!("Resonator intensity {} / 127", v(pn::RESO_INT)),
        ExtAttackControl(_) => "Listen to the start of the next note.".into(),
        ExtReleaseControl(_) => "Listen after lifting the key.".into(),
        ExtPwmControl(_) => format!("Pulse width modulation {} / 127", v(pn::SG_PWM)),
        ExtMg1LevelControl(_) => "Check MG1 intensity at its destination.".into(),
        ExtMg1FreqControl(_) => "Listen for a change in MG1 speed.".into(),
        _ => return String::new(),
    };
    match (c.from, c.to) {
        (Mg1Out(n), ExtFreqControl(_)) if n == p => hint.push_str("   Without a cord, use MG1 under FREQUENCY MODULATION."),
        (Mg1Out(n), ExtCutoffControl(_)) if n == p => hint.push_str("   Without a cord, use MG1 under CUT OFF FREQ MODULATION."),
        (Mg2Out(n), ExtPeakFreqControl(_)) if n == p => hint.push_str("   Without a cord, use PEAK FREQ MODULATION BY MG2."),
        _ => {}
    }
    format!("{panel}  ·  {hint}")
}

fn cable_color(c: &VirtualCable, alpha: f32) -> Color32 {
    let [r, g, b] = c.rgb();
    Color32::from_rgba_unmultiplied(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0) as u8)
}

/// Bezier control points for a cord hanging between `a` and `b`. `scale` is
/// the panel's screen scale; the sag shrinks with it so a cord on a small
/// window does not hang across the keyboard.
pub fn sag_points(a: Pos2, b: Pos2, scale: f32) -> [Pos2; 4] {
    // Real cords hang, but a long one must not drop off the bottom of the case.
    let sag = (36.0 + a.distance(b) * 0.18).min(120.0) * (scale / 0.85).clamp(0.35, 1.0);
    [a, a + Vec2::new((b.x - a.x) * 0.15, sag), b + Vec2::new((a.x - b.x) * 0.15, sag), b]
}

/// One cord: shadow, body and sheen at `color`, then both plugs at `plug_alpha`.
fn paint_cord(painter: &egui::Painter, a: Pos2, b: Pos2, color: Color32, width: f32, scale: f32, plug_alpha: u8) {
    let pts = sag_points(a, b, scale);
    let shadow = pts.map(|p| p + Vec2::new(2.0, 4.0));
    painter.add(CubicBezierShape::from_points_stroke(
        shadow,
        false,
        Color32::TRANSPARENT,
        Stroke::new(width + 1.0, Color32::from_black_alpha((f32::from(color.a()) * 0.35) as u8)),
    ));
    painter.add(CubicBezierShape::from_points_stroke(pts, false, Color32::TRANSPARENT, Stroke::new(width, color)));
    let sheen = Color32::from_rgba_unmultiplied(255, 255, 255, (f32::from(color.a()) * 0.22) as u8);
    painter.add(CubicBezierShape::from_points_stroke(
        pts.map(|p| p + Vec2::new(-0.8, -0.9)),
        false,
        Color32::TRANSPARENT,
        Stroke::new(width * 0.25, sheen),
    ));
    for end in [a, b] {
        let barrel = Rect::from_center_size(end + Vec2::new(0.0, 6.0), Vec2::new(8.0, 14.0));
        painter.rect_filled(barrel, 2.0, Color32::from_rgba_unmultiplied(40, 40, 44, plug_alpha));
        painter.circle_filled(end, 5.0, Color32::from_rgba_unmultiplied(190, 194, 200, plug_alpha));
    }
}

impl CableBay {
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.jacks.clear();
        // A drag left dangling (Stage Mode took the frame over mid-drag, or a release the
        // `any_released()` one-frame window missed) must not pin its preview cord to the
        // pointer forever: with no button held, no drag is happening, so drop it. The release
        // frame itself keeps the drag, because `primary_down()` is already false there and
        // `finish()` resolves the drop on `any_released()` in that same frame.
        if !ctx.input(|i| i.pointer.primary_down() || i.pointer.any_released()) {
            self.drag_from = None;
        }
    }

    /// Make the jack at `center` interactive and record where it is. The
    /// caller paints the socket; the return value says whether to highlight it.
    pub fn jack_at(&mut self, ui: &Ui, jack: JackId, center: Pos2, radius: f32, cables: &[VirtualCable], actions: &mut Vec<CableAction>) -> bool {
        let touches = |c: &&VirtualCable| c.from == jack || c.to == jack;
        let pending = cables.iter().filter(touches).any(|c| {
            !c.acknowledged_by_user && self.review_jack.is_none_or(|j| c.from == j || c.to == j)
        });
        let rect = Rect::from_center_size(center, Vec2::splat(radius * 2.6));
        let resp = ui.interact(rect, ui.scope_id().with(("jack", jack)), Sense::click_and_drag());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, jack.label()));
        self.jacks.insert(jack, (center, radius));
        if resp.drag_started() {
            self.drag_from = Some(jack);
        }
        if resp.secondary_clicked() && cables.iter().any(|c| touches(&c)) {
            actions.push(CableAction::UnplugJack(jack));
        }
        if resp.clicked() && cables.iter().any(|c| touches(&c)) {
            actions.push(CableAction::ShowPlan(jack));
        }
        // While a cord is being dragged, every jack it could legally land on
        // lights up, so the drop targets read at a glance; jacks the drop could
        // never validate stay dark.
        let target = self.drag_from.is_some_and(|f| {
            f != jack && (f.is_output() && jack.is_input() || f.is_input() && jack.is_output())
        });
        let hot = self.drag_from == Some(jack) || pending || resp.hovered() || target;
        // Built only while the tooltip shows.
        resp.on_hover_ui(|ui| {
            let mut tip = format!("{}\nDrag to plan a cord. Plug it in on the PS-3300.\nUSB cannot connect or detect jacks.\nClick to review cords. Right-click to remove the drawing.", jack.label());
            for c in cables.iter().filter(touches) {
                let todo = if c.acknowledged_by_user { " (marked · check both plugs)" } else { " (planned)" };
                tip.push_str(&format!("\n{}{todo}", cable_label(c)));
            }
            ui.label(tip);
        });
        hot
    }

    fn jack_near(&self, p: Pos2) -> Option<JackId> {
        self.jacks
            .iter()
            .map(|(j, (pos, r))| (*j, pos.distance(p), *r))
            .filter(|(_, d, r)| *d < (*r).max(16.0))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(j, _, _)| j)
    }

    /// Paint every cord, the cord being dragged, and resolve a finished drag.
    /// With `fade` (the pointer is over the panel) plugged-in cords drop to a
    /// third of their opacity so the labels under them read; their plugs and
    /// cords still waiting to be plugged stay as they are. `scale` is the
    /// panel's screen scale.
    pub fn finish(&mut self, ctx: &egui::Context, clip: Rect, cables: &[VirtualCable], actions: &mut Vec<CableAction>, fade: bool, scale: f32) {
        let painter = ctx.layer_painter(LayerId::new(Order::Middle, Id::unique("ps3300-cables"))).with_clip_rect(clip);
        let time = ctx.input(|i| i.time) as f32;
        let mut animating = false;
        let fade = fade && self.drag_from.is_none() && self.review_jack.is_none();
        for c in cables {
            let (Some(&(a, ra)), Some(&(b, rb))) = (self.jacks.get(&c.from), self.jacks.get(&c.to)) else { continue };
            if self.review_jack.is_some_and(|j| c.from != j && c.to != j) {
                paint_cord(&painter, a, b, cable_color(c, self.opacity * 0.18), 3.0, scale, 48);
                continue;
            }
            let (alpha, width) = if c.acknowledged_by_user {
                (if fade { self.opacity * 0.33 } else { self.opacity }, 4.5)
            } else {
                animating = true;
                let pulse = 0.5 + 0.5 * (time * 4.0).sin();
                ((self.opacity * (0.55 + 0.45 * pulse)).max(0.35), 4.5 + 2.0 * pulse)
            };
            let plug = (self.opacity.max(alpha) * 255.0) as u8;
            if !c.acknowledged_by_user {
                paint_cord(&painter, a, b, cable_color(c, alpha * 0.35), width + 6.0, scale, 0);
            }
            paint_cord(&painter, a, b, cable_color(c, alpha), width, scale, plug);
            if self.review_jack.is_some() {
                for (p, radius) in [(a, ra), (b, rb)] {
                    painter.circle_stroke(p, radius.max(5.0) + 3.0, Stroke::new(2.0, crate::widgets::VFD_CYAN));
                }
            }
        }

        if let Some(from) = self.drag_from {
            let pointer = ctx.input(|i| i.pointer.interact_pos());
            if let (Some(&(a, _)), Some(p)) = (self.jacks.get(&from), pointer) {
                let preview = VirtualCable::new(from, from, "").with_color("#f0c040");
                paint_cord(&painter, a, p, cable_color(&preview, 0.8), 4.0, scale, 204);
                animating = true;
            }
            if ctx.input(|i| i.pointer.any_released()) {
                if let Some(to) = pointer.and_then(|p| self.jack_near(p))
                    && to != from
                {
                    let (src, dst) = if from.is_output() || !to.is_output() { (from, to) } else { (to, from) };
                    let mut cable = VirtualCable::new(src, dst, "");
                    cable.color_hex = ["#e0533a", "#3a8fe0", "#e0c23a", "#4cc26a", "#c23ae0"][cables.len() % 5].into();
                    if let Err(e) = cable.validate() {
                        // Say why the drop did nothing; a silent miss would read
                        // as the bay being broken. The refusal takes no control.
                        actions.push(CableAction::DropRefused(e.to_string()));
                    } else {
                        actions.push(CableAction::Connect(cable));
                    }
                }
                self.drag_from = None;
            }
        }
        if animating {
            crate::colour::animate(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sag_hangs_below_both_ends() {
        let [a, c1, c2, b] = sag_points(Pos2::new(0.0, 0.0), Pos2::new(200.0, 0.0), 0.85);
        assert!(c1.y > a.y && c2.y > b.y);
        assert!(c1.y >= 36.0);
        let [_, small, ..] = sag_points(Pos2::new(0.0, 0.0), Pos2::new(200.0, 0.0), 0.3);
        assert!(small.y < c1.y && small.y > 0.0, "a smaller panel hangs its cords less");
    }

    #[test]
    fn cable_label_names_route_and_purpose() {
        let c = VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "Stepped pitch");
        assert_eq!(cable_label(&c), format!("{} -> {}  Stepped pitch", JackId::SampleHoldOut1.label(), JackId::ExtFreqControl(2).label()));
        assert!(PLUGGED_LABEL.contains("plugged"), "the tick box must say the step is manual");
    }

    #[test]
    fn a_cord_hint_reads_only_the_destination_and_never_crosses_panels_with_the_internal_mg() {
        use JackId::*;
        use ps3300_core::cc::panel as pn;
        let mut panels = [[0; 128]; 3];
        panels[1][pn::SG_MOD_EXT as usize] = 17;
        panels[1][pn::SG_MOD_ON as usize] = 127;
        let hint = |from, to| cord_hint(&VirtualCable::new(from, to, ""), &panels);
        let cross = hint(Mg1Out(1), ExtFreqControl(2));
        assert!(cross.contains("CENTER") && cross.contains("on · EXT 17"));
        assert!(!cross.contains("Without a cord"));
        assert!(hint(Mg1Out(2), ExtFreqControl(2)).contains("Without a cord"));
        assert!(hint(Mg2Out(3), ExtPeakFreqControl(3)).contains("BY MG2"));
        assert!(!hint(Mg2Out(3), ExtCutoffControl(3)).contains("Without a cord"));
        assert!(hint(Mg1Out(1), ExtCutoffControl(3)).contains("off · EXT 0"));
        assert!(hint(Mg1Out(1), Junction(2)).contains("No audio check"));
    }

    /// The delay the bay asks for before its next pass, when passes come `apart` seconds apart.
    fn next_pass(cable: &VirtualCable, apart: f64) -> std::time::Duration {
        next_pass_for_jack(cable, apart, None)
    }

    fn next_pass_for_jack(cable: &VirtualCable, apart: f64, jack: Option<JackId>) -> std::time::Duration {
        let ctx = egui::Context::default();
        let mut bay = CableBay { review_jack: jack, ..Default::default() };
        bay.jacks.insert(cable.from, (Pos2::new(20.0, 20.0), 6.0));
        bay.jacks.insert(cable.to, (Pos2::new(200.0, 20.0), 6.0));
        let mut delay = std::time::Duration::ZERO;
        // egui asks for passes of its own over the first few.
        for pass in 0..10 {
            let input = egui::RawInput { time: Some(f64::from(pass) * apart), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| bay.finish(ui.ctx(), Rect::EVERYTHING, std::slice::from_ref(cable), &mut Vec::new(), false, 1.0));
            out.textures_delta.clear();
            delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        delay
    }

    #[test]
    fn cord_review_gives_other_pending_cords_a_rest() {
        let cable = VirtualCable::new(JackId::Mg1Out(1), JackId::ExtFreqControl(2), "");
        let delay = |jack| next_pass_for_jack(&cable, 1.0 / 120.0, Some(jack));
        assert_eq!(delay(cable.from), std::time::Duration::ZERO);
        assert_eq!(delay(cable.to), std::time::Duration::ZERO);
        assert!(delay(JackId::Mg1Out(3)) > std::time::Duration::from_secs(1), "unrelated cords kept pulsing");
    }

    /// A suggested cord can wait for hours, and a covered window is not held back by the display.
    #[test]
    fn a_cord_that_waits_moves_at_the_displays_rate_and_does_not_spin() {
        let mut cable = VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "Stepped pitch");
        assert_eq!(next_pass(&cable, 1.0 / 120.0), std::time::Duration::ZERO, "it pulses at the display's rate");
        assert!(next_pass(&cable, 0.0003) >= std::time::Duration::from_millis(8), "nothing held the last pass back");
        cable.acknowledged_by_user = true;
        assert!(next_pass(&cable, 1.0 / 120.0) > std::time::Duration::from_secs(1), "a plugged cord rests");
    }
}
