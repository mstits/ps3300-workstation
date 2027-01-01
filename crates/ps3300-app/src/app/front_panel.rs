//! The PS-3300 FS front, drawn as one instrument. Every control sits where it
//! sits on Korg's product photo: positions were measured from the photo in a
//! per-unit frame (one PSU-3301 or PSU-3302 is about 710 by 1070 design
//! units), and the whole case is scaled to the window as a single picture.
//!
//! Drawing and input share one pass: each control paints itself and asks egui
//! for a response on its own rectangle, then reports an [`Edit`] or a
//! [`PanelAction`] for the app to apply after the frame.

use std::sync::LazyLock;

use eframe::egui::{Align2, Color32, FontId, InputState, Key, Pos2, Rangef, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use ps3300_core::cables::JackId;
use ps3300_core::cc::{PITCH_CLASS_NAMES, mixer, panel as pn};
use ps3300_core::codec::{Codec, cc_to_selector, selector_to_cc};
use ps3300_core::hardware::CcTarget;
use ps3300_core::run_mixer::is_volume;
use ps3300_core::semantic::{FieldInfo, MIXER_FIELDS, PANEL_FIELDS};
use ps3300_midi::WireLayout;

use super::activity::{KeySource, PANEL_NAMES};
use super::panel_pen::{Dial, HEADER_Y, Pen, SILK, SILK_SOFT};
use super::{Edit, Fx, field, selector_steps, silk};
use crate::cables_ui::CableBay;
use crate::widgets::{self, AGENT_AMBER, KORG_ORANGE, LED_RED, VFD_BG, VFD_CYAN};

/// Size of the whole drawing in design units.
pub const DESIGN: Vec2 = Vec2::new(2948.0, 1490.0);

const CASE_SIDE: f32 = 60.0;
const CASE_TOP: f32 = 40.0;
const UNIT_PITCH: f32 = 711.0;
const PANEL_BOTTOM: f32 = 1107.0;
/// The PS-3010 is a separate keyboard; the shelf between it and the case is
/// kept narrow so the panels get the height.
const KBD_TOP: f32 = 1150.0;
const KBD_BOTTOM: f32 = 1416.0;
const KEYS_LEFT: f32 = 800.0;
const KEYS_RIGHT: f32 = 2900.0;
const KEYS_TOP: f32 = KBD_TOP + 10.0;
/// The fewest pixels for one design unit at which the panel is lettered. Under it most letters are
/// two pixels high: they cannot be read, and whole pixels leave no gap between them and the lines.
const LETTERING_SCALE: f32 = 0.2;
/// The radius of the line printed round MG1's wave names.
const MG1_RING: f32 = 78.0;
/// The first line of a name over a control jack, and the width of such a name where jacks stand
/// side by side.
const EXT_Y: f32 = 846.0;
const EXT_W: f32 = 58.0;
/// Unit names for hover text and widget ids: a panel goes by the word on its badge.
const SCOPES: [&str; 4] = [PANEL_NAMES[0], PANEL_NAMES[1], PANEL_NAMES[2], "PSU-3302"];
/// Lit keys: an agent or a MIDI file, and this window's own key clicks and trajectories.
pub(super) const KEY_AGENT: Color32 = Color32::from_rgb(120, 220, 205);
const KEY_AGENT_BLACK: Color32 = Color32::from_rgb(40, 160, 145);
pub(super) const KEY_WINDOW: Color32 = Color32::from_rgb(250, 196, 150);
const KEY_WINDOW_BLACK: Color32 = Color32::from_rgb(200, 110, 60);

/// What the panel shows besides the patch: lit keys, the connection, MIDI
/// channels and which panels an agent is playing.
pub struct PanelView<'a> {
    pub keys: &'a [(u8, KeySource)],
    /// The synth hears this window: its port reads connected and the MIDI worker runs. POWER is
    /// full while it does and dim otherwise.
    pub connected: bool,
    pub layout: WireLayout,
    /// Panels sounding notes now (LEFT, CENTER, RIGHT).
    pub sounding: [bool; 3],
    /// Panels an agent job is playing; outlined in agent amber.
    pub agent_panels: [bool; 3],
}

/// Something on the panel that the app must do after the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelAction {
    Program(u8),
    Write,
    /// An on-screen key the pointer holds down this frame. It sounds until a frame comes
    /// without it ([`HeldKeys`]).
    Audition(u8),
}

/// The name a control goes by, which says when the person keeps it.
fn control_name(name: String, kept: bool) -> String {
    if kept { format!("{name}, kept as it is") } else { name }
}

/// What the hover of a kept control says under its value.
fn kept_words(ui: &mut Ui, kept: bool) {
    if kept {
        ui.label("Kept as it is. Your own hand still moves it.");
    }
}

/// Where the bar of a kept switch stands: under it, or over it where ON or AUTO is printed right
/// under it.
fn switch_bar(name: &str) -> f32 {
    if matches!(name, "sg_mod_reverse" | "sg_mod_on" | "cutoff_mod_on" | "amp_mod_on") { 15.0 } else { -15.0 }
}

/// A knob's value on its own printed dial: 0 to 10, or -5 to +5 for a centred one.
pub(super) fn dial_reading(codec: Codec, value: u8) -> String {
    match codec {
        Codec::Bipolar(_) => format!("{:+.1}", ps3300_core::codec::cc_to_bipolar(value, 5.0)),
        _ => format!("{:.1}", f32::from(value) / 127.0 * 10.0),
    }
}

/// Blink level for an LED following an LFO at `hz`. Fast rates read as steady.
fn lfo_led(time: f64, hz: f32) -> f32 {
    if hz > 12.0 {
        return 0.6;
    }
    let phase = (time * f64::from(hz)).fract() as f32;
    1.0 - (phase * 2.0 - 1.0).abs()
}

/// MG1 runs 0.08 Hz to 2 kHz, MG2 0.2 to 20 Hz (owner's manual). The knob
/// law is taken as exponential.
/// Exponential law between two rates; used where nothing was measured.
fn mg_hz(value: u8, lo: f32, hi: f32) -> f32 {
    lo * (hi / lo).powf(f32::from(value) / 127.0)
}

/// Rate in Hz from a measured (knob, Hz) table, interpolated in log Hz.
fn measured_hz(value: u8, table: &[(f32, f32)]) -> f32 {
    let x = f32::from(value) / 127.0;
    let i = table.iter().rposition(|&(k, _)| k <= x).unwrap_or(0).min(table.len() - 2);
    let ((x0, h0), (x1, h1)) = (table[i], table[i + 1]);
    let t = (x - x0) / (x1 - x0);
    (h0.ln() + (h1.ln() - h0.ln()) * t).exp()
}

/// MG1 and MG2 rates measured on a PS-3300 FS (reference/measured-response.md).
/// The ends past the last measurement follow the manual's 2 kHz and 20 Hz.
const MG1_HZ: [(f32, f32); 7] = [(0.0, 0.08), (0.1, 0.34), (0.2, 0.55), (0.3, 1.6), (0.45, 7.0), (0.6, 11.4), (1.0, 2000.0)];
const MG2_HZ: [(f32, f32); 8] = [(0.0, 0.12), (0.03, 0.78), (0.06, 1.41), (0.1, 2.12), (0.3, 5.82), (0.5, 9.76), (0.7, 13.5), (1.0, 20.0)];

const WHITE_STEPS: [u8; 7] = [0, 2, 4, 5, 7, 9, 11];

/// White keys, then black keys with the index of the white key before them.
type KeyLayout = (Vec<u8>, Vec<(u8, usize)>);

/// The 49 keys, C3 to C7: white keys in order, then black keys with the white
/// key index they sit after.
fn key_layout() -> &'static KeyLayout {
    static KEYS: LazyLock<KeyLayout> = LazyLock::new(|| {
        let whites: Vec<u8> = (48..=96u8).filter(|n| WHITE_STEPS.contains(&(n % 12))).collect();
        let blacks = whites.iter().enumerate().filter(|(_, n)| [0, 2, 5, 7, 9].contains(&(*n % 12)) && **n < 96).map(|(i, n)| (n + 1, i)).collect();
        (whites, blacks)
    });
    &KEYS
}

/// Which MIDI channel a unit listens on, as its badge prints it.
fn channel_badge(unit: usize, layout: &WireLayout) -> String {
    let g = layout.global_channel + 1;
    match unit {
        0..=2 if layout.multi_channel => format!("{}  CH {}", PANEL_NAMES[unit], unit + 1),
        0..=2 => format!("{}  shared CH {g}", PANEL_NAMES[unit]),
        _ => format!("MIXER  CH {g}"),
    }
}

/// Where the keys begin, top down, with the whole instrument drawn into `rect`.
pub(super) fn keys_top(rect: Rect) -> f32 {
    rect.top() + KEYS_TOP * rect.width() / DESIGN.x
}

impl super::Ps3300App {
    /// Draw the whole instrument into `rect` (already sized to `DESIGN`'s
    /// aspect) and collect edits and actions into `fx`.
    pub(super) fn front_panel(&mut self, ui: &Ui, fx: &mut Fx<'_>, rect: Rect, view: &PanelView<'_>, docked: bool) {
        let (held, connected) = (view.keys, view.connected);
        let s = rect.width() / DESIGN.x;
        let overview = s * ui.painter().pixels_per_point() < LETTERING_SCALE || (docked && s < 0.21);
        let pen = Pen { painter: ui.painter().clone(), origin: rect.min, ps: s, s, dx: 0.0, dy: 0.0, overview };
        let time = ui.input(|i| i.time);

        // Case: walnut box round the four units, then the keyboard below.
        pen.wood(0.0, 0.0, DESIGN.x, PANEL_BOTTOM + 20.0, false);
        pen.wood(0.0, 0.0, DESIGN.x, CASE_TOP, true);
        pen.painter.rect_filled(pen.rect(CASE_SIDE - 4.0, CASE_TOP - 4.0, DESIGN.x - CASE_SIDE + 4.0, PANEL_BOTTOM + 4.0), 0.0, Color32::from_rgb(12, 12, 13));
        for x in [CASE_SIDE + 700.0, CASE_SIDE + 1400.0, CASE_SIDE + 2100.0] {
            pen.screw(x, CASE_TOP / 2.0);
        }

        for p in 0..3u8 {
            let unit = pen.at(CASE_SIDE + f32::from(p) * UNIT_PITCH - 13.0, CASE_TOP - 8.0);
            self.psu_3301(ui, &unit, fx, p, time);
        }
        let unit = pen.at(CASE_SIDE + 3.0 * UNIT_PITCH - 5.0, CASE_TOP - 8.0);
        self.psu_3302(ui, &unit, fx, time, connected);
        for p in 0..3 {
            if view.agent_panels[p] {
                let x0 = CASE_SIDE + p as f32 * UNIT_PITCH;
                let r = pen.rect(x0, CASE_TOP, x0 + 709.0, PANEL_BOTTOM - 1.0);
                pen.painter.rect_stroke(r, 0.0, Stroke::new(3.0, AGENT_AMBER), StrokeKind::Inside);
            }
        }
        unit_badges(ui, &pen, view);

        // Keyboard: walnut shelf, PS-3010 panel, keys and the front rail.
        pen.wood(18.0, PANEL_BOTTOM + 20.0, DESIGN.x - 18.0, KBD_TOP, true);
        pen.wood(0.0, KBD_TOP, 50.0, KBD_BOTTOM, false);
        pen.wood(DESIGN.x - 48.0, KBD_TOP, DESIGN.x, KBD_BOTTOM, false);
        pen.wood(0.0, KBD_BOTTOM, DESIGN.x, DESIGN.y, true);
        for x in [170.0, 680.0, 2270.0, 2780.0] {
            pen.screw(x, (KBD_BOTTOM + DESIGN.y) / 2.0);
        }
        pen.painter.rect_filled(pen.rect(50.0, KBD_TOP, DESIGN.x - 48.0, KBD_BOTTOM), 0.0, Color32::from_rgb(14, 14, 15));
        self.ps_3010(ui, &pen, fx);
        keyboard(ui, &pen, fx, held);
        key_legend(&pen);
    }

    /// A CC knob, switch or selector at a measured spot.
    #[allow(clippy::too_many_arguments)]
    fn control_at(&self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, target: CcTarget, scope: &str, f: &FieldInfo, x: f32, y: f32, r: f32) {
        let cc = f.cc[0];
        let value = fx.live.get(target, cc);
        let stored = fx.stored.get(target, cc);
        let label = silk(f.name);
        let id = ui.scope_id().with(("front", scope, cc));
        // The tick ring and ghost dot sit out to r+15 design units; the old r+5 circle made
        // clicks on a knob's own numerals and ticks dead ground. The panel pitch (~98 between
        // the closest pair) still separates two r+15 circles.
        let size = match f.codec {
            Codec::Switch => Vec2::new(26.0, 40.0) * pen.s,
            _ => Vec2::splat((r * 2.0 + 30.0) * pen.s),
        };
        let resp = ui.interact(Rect::from_center_size(pen.p(x, y), size), id, Sense::click_and_drag());
        let guide = self.changes.marks(target, cc) || match target {
            CcTarget::Mixer => self.find_mixer_mark(cc),
            CcTarget::Panel(p) => self.find_tuning_mark(usize::from(p), cc),
        };
        if guide {
            // Keep the SCALE ring inside the four printed footage labels,
            // even when the selector is just a few pixels across.
            let radius = match f.codec {
                Codec::Switch => 22. * pen.s,
                Codec::Selector(_) => r * pen.s + 1.3,
                _ if pen.s >= 0.7 => (r + 2.) * pen.s,
                _ => (r + 14.) * pen.s,
            };
            pen.painter.circle_stroke(pen.p(x, y), radius, Stroke::new(2., VFD_CYAN));
        }
        if let CcTarget::Panel(p) = target
            && let Some(change) = self.find_mark(usize::from(p), cc)
        {
            pen.painter.circle_stroke(pen.p(x, y), (r + 14.) * pen.s, Stroke::new(2., KORG_ORANGE));
            if resp.hovered() {
                resp.clone().on_hover_text(format!("{label}   {change}"));
            }
        }
        let hot = resp.hovered() || resp.dragged();
        let kept = fx.hands.pinned(target, cc);
        let mut edit = None;
        match f.codec {
            Codec::Unit | Codec::Bipolar(_) => {
                edit = widgets::handle_drag(ui, &resp, value, self.defaults.get(target, cc));
                let shown = edit.map_or(value, |e| e.value);
                let dial = if matches!(f.codec, Codec::Bipolar(_)) { Dial::Bipolar } else { Dial::Unit };
                // While a mode runs a channel volume stands where it is set, and the dot is the
                // level the mode holds under it.
                let held = fx.channels.filter(|_| is_volume(target, cc)).and_then(|c| Some(c[mixer::CH_VOLUME.iter().position(|&v| v == cc)?]));
                let marked = held.map_or(stored, |c| c.level);
                let ghost = (marked != shown).then_some(f32::from(marked) / 127.0);
                pen.knob_face(x, y, r, f32::from(shown) / 127.0, dial, ghost, hot);
                if let Some((home, visit)) = self.taught_dial(target, cc) {
                    pen.teaching_ring(x, y, r, home, visit);
                }
                resp.widget_info(|| WidgetInfo::slider(true, f64::from(shown), control_name(format!("{scope} {label}"), kept)));
                if widgets::showing_value(ui, &resp) {
                    widgets::value_tag(ui, pen.p(x, y - r - 16.0), &format!("{label} {}", dial_reading(f.codec, shown)));
                }
                // Tooltips are formatted only while they show.
                resp.on_hover_ui(|ui| {
                    ui.label(format!(
                        "{scope} {label}: {} on the dial (CC value {shown})\nDrag, scroll or use the arrow keys to turn it; Shift for fine steps. \
                         Double-click resets it.",
                        dial_reading(f.codec, shown)
                    ));
                    kept_words(ui, kept);
                    if let Some(c) = held {
                        let level = dial_reading(f.codec, c.level);
                        ui.label(if c.limits {
                            format!("The running mode plays at {level} now, the orange dot, and never over this knob.")
                        } else {
                            format!("The running mode plays at {level} now, the orange dot. Turn this knob to set the most it may reach.")
                        });
                    }
                });
            }
            Codec::Switch => {
                let on = value >= 64;
                if resp.clicked() {
                    edit = Some(widgets::WidgetEdit { value: if on { 0 } else { 127 }, discrete: true });
                }
                let shown = edit.map_or(on, |e| e.value >= 64);
                let orange = f.name != "reso_mg2_mod_on" && f.name != "sh_synchro" && f.name != "geg_trigger_auto";
                pen.switch_face(x, y, shown, orange, (stored >= 64) != shown, hot);
                resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, shown, control_name(format!("{scope} {label}"), kept)));
                resp.on_hover_ui(|ui| {
                    ui.label(format!("{scope} {label}: {}", if shown { "ON" } else { "OFF" }));
                    kept_words(ui, kept);
                });
            }
            Codec::Selector(_) => {
                let steps = selector_steps(f.name);
                let n = steps.len();
                let cur = usize::from(cc_to_selector(value, n as u8)).min(n - 1);
                let acc_id = id.with("acc");
                let mut next = cur;
                // A drag that runs into a range end must not bank the overshoot:
                // clamp the accumulator at the step threshold so reversing costs
                // a fresh drag, and clear it whenever a gesture ends so a stale
                // remainder cannot fire an extra step on the next one.
                if resp.clicked() {
                    next = (cur + 1) % n;
                    ui.data_mut(|d| d.insert_temp::<f32>(acc_id, 0.0));
                } else if resp.drag_stopped() {
                    ui.data_mut(|d| d.insert_temp::<f32>(acc_id, 0.0));
                } else if resp.dragged() {
                    let mut acc = ui.data_mut(|d| d.get_temp::<f32>(acc_id)).unwrap_or(0.0) - resp.drag_delta().y;
                    if acc > 14.0 && cur + 1 < n {
                        next = cur + 1;
                        acc = 0.0;
                    } else if acc < -14.0 && cur > 0 {
                        next = cur - 1;
                        acc = 0.0;
                    } else if acc.abs() > 14.0 {
                        acc = acc.signum() * 14.0;
                    }
                    ui.data_mut(|d| d.insert_temp::<f32>(acc_id, acc));
                }
                if next != cur {
                    edit = Some(widgets::WidgetEdit { value: selector_to_cc(next as u8, n as u8), discrete: true });
                }
                let ghost = usize::from(cc_to_selector(stored, n as u8));
                let (a0, a1) = if f.name == "scale" { (-150.0, -30.0) } else { (-172.0, -8.0) };
                let ring = (f.name == "mg1_waveform").then_some(MG1_RING);
                pen.selector_face(x, y, r, steps, next, (ghost != next).then_some(ghost), a0, a1, ring, hot);
                resp.widget_info(|| WidgetInfo::labeled(Role::Slider, true, control_name(format!("{scope} {label}"), kept)));
                resp.on_hover_ui(|ui| {
                    ui.label(format!("{scope} {label}: {} (click or drag to step)", steps[next]));
                    kept_words(ui, kept);
                });
            }
        }
        if kept {
            pen.kept_bar(x, y, if f.codec == Codec::Switch { switch_bar(f.name) } else { r });
        }
        if let Some(e) = edit {
            fx.edits.push(Edit { target, cc, value: e.value, discrete: e.discrete, label: format!("{scope} {label}") });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pk(&self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, p: u8, name: &str, x: f32, y: f32, r: f32) {
        self.control_at(ui, pen, fx, CcTarget::Panel(p), SCOPES[usize::from(p.min(2))], field(PANEL_FIELDS, name), x, y, r);
    }

    #[allow(clippy::too_many_arguments)]
    fn mk(&self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, name: &str, x: f32, y: f32, r: f32) {
        self.control_at(ui, pen, fx, CcTarget::Mixer, SCOPES[3], field(MIXER_FIELDS, name), x, y, r);
    }

    /// The same six controls as the mixer, including keyboard, hover, edit
    /// and undo handling. Only their layout and interaction IDs differ.
    pub(super) fn mixer_close_up(&self, ui: &Ui, fx: &mut Fx<'_>, area: Rect) {
        let pen = Pen { painter: ui.painter().clone(), origin: area.min, ps: 1., s: 1.,
            dx: 0., dy: 0., overview: false };
        let width = area.width() / 3.;
        pen.painter.rect_filled(area, 3., super::panel_pen::PANEL);
        for (i, panel) in PANEL_NAMES.iter().enumerate() {
            let x = width * (i as f32 + 0.5);
            let k = i + 1;
            if i > 0 {
                pen.rule(x - width / 2., 6., x - width / 2., 109.);
            }
            pen.text(x, 11., 13., &format!("CH-{k}   {panel}"));
            let on = fx.live.get(CcTarget::Mixer, mixer::CH_ON[i]) >= 64;
            let value = fx.live.get(CcTarget::Mixer, mixer::CH_VOLUME[i]);
            let issue = self.find_mixer_mark(mixer::CH_VOLUME[i]);
            pen.text(x - 41., 106., 11., if on { "SIGNAL ON" } else { "SIGNAL OFF" });
            let percent = 100. * f32::from(value) / 127.;
            pen.text_color(x + 32., 106., 11., &format!("VOL {percent:.1}%"), if issue { VFD_CYAN } else { SILK });
            for (name, at, r) in [("on", x - 41., 0.), ("volume", x + 32., 21.)] {
                self.control_at(ui, &pen, fx, CcTarget::Mixer, "Mixer close-up",
                    field(MIXER_FIELDS, &format!("ch{k}_{name}")), at, 59., r);
            }
        }
    }

    /// A front-panel knob that is not on MIDI (volumes and limiters set by hand).
    #[allow(clippy::too_many_arguments)]
    fn manual_knob(ui: &Ui, pen: &Pen, x: f32, y: f32, r: f32, frac: f32, dial: Dial, name: &str) {
        let rect = Rect::from_center_size(pen.p(x, y), Vec2::splat((r * 2.0 + 30.0) * pen.s));
        let resp = ui.interact(rect, ui.scope_id().with(("manual", name)), Sense::hover());
        pen.knob_face(x, y, r, frac, dial, None, false);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, name));
        resp.on_hover_ui(|ui| { ui.label(format!("{name}: set by hand on the hardware; not on MIDI")); });
    }

    #[allow(clippy::too_many_arguments)]
    fn jack_at(cables: &mut CableBay, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, jack: JackId, x: f32, y: f32) {
        let hot = cables.jack_at(ui, jack, pen.p(x, y), pen.l(15.0), &fx.live.virtual_cables, &mut fx.actions);
        pen.jack_face(x, y, hot);
    }

    fn psu_3301(&mut self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, p: u8, time: f64) {
        let n = p + 1;
        pen.panel(13.0, 8.0, 722.0, 1075.0);
        // The MIDI channel is on the badge above the unit (`unit_badges`), from the live layout.
        pen.header("PSU-3301", header_drop(pen));
        for (x, y) in [(118.0, 30.0), (615.0, 30.0), (37.0, 318.0), (705.0, 318.0), (340.0, 318.0), (37.0, 893.0), (705.0, 893.0), (340.0, 895.0), (130.0, 1052.0), (620.0, 1052.0)] {
            pen.screw(x, y);
        }

        // Silkscreen rules.
        for x in [218.0, 345.0, 480.0] {
            pen.rule(x, 72.0, x, 597.0);
        }
        pen.rule(480.0, 222.0, 722.0, 222.0);
        pen.rule(480.0, 392.0, 600.0, 392.0);
        pen.rule(600.0, 392.0, 600.0, 597.0);
        pen.rule(13.0, 597.0, 722.0, 597.0);
        for x in [220.0, 352.0, 608.0] {
            pen.rule(x, 597.0, x, 940.0);
        }
        pen.rule(13.0, 940.0, 722.0, 940.0);

        // Section titles.
        pen.text_w(118.0, 78.0, 14.0, 196.0, "SIGNAL GENERATORS");
        pen.text_w(281.5, 78.0, 14.0, 115.0, "DYNAMIC LP FILTERS");
        pen.text_w(413.0, 78.0, 14.0, 126.0, "ENVELOPE MODIFIERS");
        pen.text_w(600.0, 80.0, 14.0, 220.0, "SIGNAL MODIFIERS");

        // SIGNAL GENERATORS
        pen.text(120.0, 97.0, 12.0, "WAVE FORM");
        self.pk(ui, pen, fx, p, "sg_waveform", 120.0, 170.0, 34.0);
        pen.text_open(120.0, 228.0, 12.0, "PWM INTENSITY");
        self.pk(ui, pen, fx, p, "sg_pwm_intensity", 120.0, 272.0, 24.0);
        pen.text(196.0, 262.0, 10.0, "MG2\nOR\nEXT");
        // Between the screw at its left and the column's line.
        pen.text_w(116.0, 336.0, 12.0, 192.0, "FINE - FREQUENCY - COARSE");
        self.pk(ui, pen, fx, p, "fine_cents", 72.0, 387.0, 23.0);
        self.pk(ui, pen, fx, p, "coarse_semitones", 170.0, 387.0, 23.0);
        pen.text(120.0, 437.0, 12.0, "SCALE");
        self.pk(ui, pen, fx, p, "scale", 120.0, 510.0, 33.0);

        // DYNAMIC LP FILTERS
        pen.text_w(281.5, 97.0, 12.0, 118.0, "CUT OFF FREQUENCY");
        self.pk(ui, pen, fx, p, "cutoff", 280.0, 160.0, 30.0);
        pen.text_open(280.0, 228.0, 12.0, "PEAK");
        self.pk(ui, pen, fx, p, "peak", 280.0, 275.0, 24.0);
        pen.text_w(281.5, 335.0, 12.0, 118.0, "KBD FILTER BALANCE");
        self.pk(ui, pen, fx, p, "kbd_filter_balance", 280.0, 387.0, 24.0);
        pen.text_open(280.0, 450.0, 12.0, "EXPAND");
        self.pk(ui, pen, fx, p, "expand", 280.0, 502.0, 24.0);

        // ENVELOPE MODIFIERS
        pen.text_open(412.0, 97.0, 12.0, "ATTACK TIME");
        self.pk(ui, pen, fx, p, "em_attack", 412.0, 160.0, 30.0);
        pen.text_open(412.0, 228.0, 12.0, "DECAY TIME");
        self.pk(ui, pen, fx, p, "em_decay", 412.0, 275.0, 24.0);
        pen.text_open(412.0, 333.0, 12.0, "SUSTAIN LEVEL");
        self.pk(ui, pen, fx, p, "em_sustain", 412.0, 387.0, 24.0);
        pen.text_open(412.0, 450.0, 12.0, "RELEASE TIME");
        self.pk(ui, pen, fx, p, "em_release", 412.0, 502.0, 24.0);

        // SIGNAL MODIFIERS
        pen.text(548.0, 97.0, 12.0, "KBD VOLUME BALANCE");
        self.pk(ui, pen, fx, p, "kbd_volume_balance", 550.0, 160.0, 30.0);
        pen.text(668.0, 130.0, 12.0, "SIGNAL OUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::SignalOut(n), 662.0, 168.0);
        pen.text_open_w(532.0, 234.0, 13.0, 96.0, "RESONATORS", Align2::CENTER_CENTER);
        pen.text_open_w(538.0, 255.0, 11.0, 108.0, "RESONANCE INTENSITY", Align2::CENTER_CENTER);
        self.pk(ui, pen, fx, p, "reso_intensity", 536.0, 305.0, 24.0);
        for (i, y) in [272.0, 364.0, 455.0].into_iter().enumerate() {
            // Left of its knob's middle: the second one ends at a screw.
            pen.text_w(657.0, y - 39.5, 11.0, 76.0, &format!("RESONATOR {}", i + 1));
            self.pk(ui, pen, fx, p, ["reso_1", "reso_2", "reso_3"][i], 662.0, y, 21.0);
        }
        pen.text_w(540.0, 438.0, 12.0, 112.0, "AMPLITUDE\nMODULATION");
        self.pk(ui, pen, fx, p, "amp_mod", 540.0, 505.0, 24.0);
        pen.text_left(612.0, 548.0, 10.0, 78.0, "PEAK FREQ\nMODULATION\nBY MG2");
        self.pk(ui, pen, fx, p, "reso_mg2_mod_on", 700.0, 545.0, 0.0);
        pen.text(700.0, 576.0, 10.0, "ON");

        // Switch bar along the middle rule.
        pen.text(122.0, 568.0, 12.0, "FREQUENCY\nMODULATION");
        self.pk(ui, pen, fx, p, "sg_mod_reverse", 52.0, 597.0, 0.0);
        pen.text(95.0, 610.0, 10.0, "REVERSE");
        self.pk(ui, pen, fx, p, "sg_mod_on", 185.0, 597.0, 0.0);
        pen.text(162.0, 610.0, 10.0, "ON");
        // Left of the column's middle and narrow, so its end is not under the switch.
        pen.text_w(268.0, 568.0, 12.0, 92.0, "CUT OFF FREQ\nMODULATION");
        self.pk(ui, pen, fx, p, "cutoff_mod_on", 325.0, 597.0, 0.0);
        pen.text(302.0, 612.0, 10.0, "ON");
        self.pk(ui, pen, fx, p, "amp_mod_on", 582.0, 597.0, 0.0);
        pen.text(560.0, 612.0, 10.0, "ON");

        // FREQUENCY MODULATION (lower left)
        pen.text_left(26.0, 684.0, 10.0, 70.0, "MG1\nINTENSITY\nCONTROL");
        self.pk(ui, pen, fx, p, "sg_mod_mg1", 132.0, 692.0, 24.0);
        pen.text_left(26.0, 780.0, 10.0, 70.0, "EXT\nINTENSITY\nCONTROL");
        self.pk(ui, pen, fx, p, "sg_mod_ext", 132.0, 788.0, 24.0);
        // The jacks stand closer than their names are wide, so each name leans away from the other.
        pen.text_w(95.0, EXT_Y, 10.0, EXT_W, "EXTERNAL\nFREQUENCY\nCONTROL");
        pen.text_w(160.0, EXT_Y, 10.0, EXT_W, "EXTERNAL\nPWM\nCONTROL");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ExtFreqControl(n), 103.0, 895.0);
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ExtPwmControl(n), 152.0, 895.0);
        pen.text_color(101.5, 927.0, 8.5, "-5V ~ +5V", SILK_SOFT);
        pen.text_color(153.5, 927.0, 8.5, "-5V ~ +5V", SILK_SOFT);

        // CUT OFF FREQ MODULATION (lower)
        // Between the line at the left and the knob's ticks.
        pen.text_w(238.5, 688.0, 11.0, 27.0, "MG1");
        self.pk(ui, pen, fx, p, "cutoff_mod_mg1", 288.0, 692.0, 24.0);
        pen.text_w(238.5, 784.0, 11.0, 27.0, "EXT");
        self.pk(ui, pen, fx, p, "cutoff_mod_ext", 288.0, 788.0, 24.0);
        pen.text_w(286.0, EXT_Y, 10.0, 116.0, "EXTERNAL\nCUT OFF FREQUENCY\nCONTROL");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ExtCutoffControl(n), 288.0, 895.0);
        pen.text_color(288.0, 927.0, 9.0, "-5V ~ +5V", SILK_SOFT);

        // MODULATION GENERATOR 1 with the EM external jacks below it.
        // Left of the section's middle: the switch's ON stands at its right end.
        pen.text_w(452.0, 612.0, 13.0, 160.0, "MODULATION GENERATOR 1");
        pen.text(385.0, 630.0, 10.0, "OUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::Mg1Out(n), 385.0, 655.0);
        // Between the jack, the arrow under it and the ring, which ends above FREQUENCY.
        pen.text_w(378.0, 677.0, 9.0, 25.0, "SVP-P");
        pen.arc(472.0, 700.0, MG1_RING, 150.0, 381.0);
        pen.polyline(&[(368.0, 712.0), (395.0, 700.0), (368.0, 688.0), (368.0, 712.0)]);
        pen.polyline(&[(395.0, 700.0), (394.0, 700.0)]);
        self.pk(ui, pen, fx, p, "mg1_waveform", 472.0, 700.0, 32.0);
        pen.text(548.0, 742.0, 11.0, "FREQUENCY");
        self.pk(ui, pen, fx, p, "mg1_freq", 540.0, 790.0, 24.0);
        let v1 = fx.live.get(CcTarget::Panel(p), pn::MG1_FREQ);
        pen.led(440.0, 790.0, LED_RED, lfo_led(time, measured_hz(v1, &MG1_HZ)));
        pen.rule(446.0, 790.0, 510.0, 790.0);
        for (i, (label, jack)) in [
            ("EXTERNAL\nATTACK\nCONTROL", JackId::ExtAttackControl(n)),
            ("EXTERNAL\nRELEASE\nCONTROL", JackId::ExtReleaseControl(n)),
            ("EXTERNAL\nMG1 LEVEL\nCONTROL", JackId::ExtMg1LevelControl(n)),
            ("EXTERNAL\nMG1 FREQ\nCONTROL", JackId::ExtMg1FreqControl(n)),
        ]
        .into_iter()
        .enumerate()
        {
            let x = [392.0, 442.0, 518.0, 566.0][i];
            // The four names share the room between the lines evenly.
            pen.text_w([386.0, 448.7, 511.3, 574.0][i], EXT_Y, 9.5, EXT_W, label);
            Self::jack_at(&mut self.cables, ui, pen, fx, jack, x, 895.0);
        }
        pen.text_color(416.0, 927.0, 9.0, "-5V ~ +5V", SILK_SOFT);
        pen.text_color(516.5, 927.0, 8.5, "0V ~ +5V", SILK_SOFT);
        pen.text_color(567.5, 927.0, 8.5, "-5V ~ +5V", SILK_SOFT);

        // MODULATION GENERATOR 2
        pen.text_w(664.0, 612.0, 12.0, 105.0, "MODULATION\nGENERATOR 2");
        pen.text(665.0, 645.0, 10.0, "OUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::Mg2Out(n), 665.0, 670.0);
        pen.text(665.0, 698.0, 9.0, "SVP-P");
        let v2 = fx.live.get(CcTarget::Panel(p), pn::MG2_FREQ);
        pen.led(665.0, 720.0, LED_RED, lfo_led(time, measured_hz(v2, &MG2_HZ)));
        pen.text(662.0, 742.0, 11.0, "FREQUENCY");
        self.pk(ui, pen, fx, p, "mg2_freq", 662.0, 792.0, 24.0);
        pen.text_w(665.0, EXT_Y, 9.5, 106.0, "EXTERNAL\nPEAK FREQUENCY\nCONTROL");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ExtPeakFreqControl(n), 665.0, 895.0);
        pen.text_color(665.0, 927.0, 9.0, "-5V ~ +5V", SILK_SOFT);

        // TEMPERAMENT ADJUST
        let target = CcTarget::Panel(p);
        let panel = SCOPES[usize::from(p)];
        for (i, &cc) in pn::TEMPERAMENT.iter().enumerate() {
            let x = 85.0 + 52.7 * i as f32;
            let note = PITCH_CLASS_NAMES[i];
            pen.text(x, 958.0, 11.0, note);
            let value = fx.live.get(target, cc);
            let stored = fx.stored.get(target, cc);
            let resp = ui.interact(Rect::from_center_size(pen.p(x, 996.0), Vec2::splat(40.0 * pen.s)), ui.scope_id().with(("temper", p, i)), Sense::click_and_drag());
            let edit = widgets::handle_drag(ui, &resp, value, 64);
            let shown = edit.map_or(value, |e| e.value);
            pen.knob_face(x, 996.0, 15.0, f32::from(shown) / 127.0, Dial::Ticks, (stored != shown).then_some(f32::from(stored) / 127.0), resp.hovered() || resp.dragged());
            let cents = ps3300_core::codec::cc_to_bipolar(shown, 100.0);
            let kept = fx.hands.pinned(target, cc);
            if kept {
                pen.kept_bar(x, 996.0, 15.0);
            }
            resp.widget_info(|| WidgetInfo::slider(true, f64::from(cents), control_name(format!("{panel} temperament {note}"), kept)));
            if widgets::showing_value(ui, &resp) {
                widgets::value_tag(ui, pen.p(x, 996.0 - 30.0), &format!("{note} {cents:+.1} cents"));
            }
            resp.on_hover_ui(|ui| {
                ui.label(format!("{panel} TEMPERAMENT {note}: {cents:+.1} cents\nDrag, scroll or use the arrow keys to turn it. Double-click: 0 cents"));
                kept_words(ui, kept);
            });
            if let Some(e) = edit {
                fx.edits.push(Edit { target, cc, value: e.value, discrete: e.discrete, label: format!("{panel} temperament {note}") });
            }
        }
        pen.text_open_w(378.0, 1037.0, 13.0, 300.0, "TEMPERAMENT ADJUST", Align2::CENTER_CENTER);
    }

    fn psu_3302(&mut self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, time: f64, connected: bool) {
        pen.panel(5.0, 8.0, 700.0, 1075.0);
        pen.header("PSU-3302", header_drop(pen));
        for (x, y) in [(110.0, 32.0), (600.0, 32.0), (290.0, 180.0), (680.0, 350.0), (680.0, 635.0), (100.0, 1052.0), (600.0, 1052.0)] {
            pen.screw(x, y);
        }

        // SIGNAL MIXER: signal flow lines first, controls on top.
        pen.text_left(30.0, 73.0, 15.0, 90.0, "SIGNAL MIXER");
        pen.text_open(238.0, 82.0, 11.0, "SIGNAL SWITCH");
        for (i, y) in [130.0, 225.0, 318.0].into_iter().enumerate() {
            let k = i as u8 + 1;
            pen.rule(5.0, y, 116.0, y);
            pen.rule(160.0, y, 238.0, y);
            pen.rule(262.0, y, 312.0, y);
            pen.rule(368.0, y, 410.0, y);
            pen.rule(446.0, y, 470.0, y);
            pen.vca(138.0, y);
            pen.text_w(60.0, y - 36.0, 10.0, 80.0, &format!("CHANNEL {k}\nEXT INPUT"));
            pen.text_w(428.0, y - 36.0, 10.0, 70.0, &format!("CHANNEL {k}\nOUT"));
            // The second one begins at a screw.
            pen.text_w(340.0, y - 46.0, 11.0, 74.0, &format!("CH-{k} VOLUME"));
            pen.text_w(190.0, y + 22.0, 9.5, 62.0, "EXT. SWITCH");
            pen.text(265.0, y + 22.0, 9.5, "ON");
            pen.polyline(&[(213.0, y + 47.0), (238.0, y + 47.0), (238.0, y + 18.0)]);
            pen.text_color(195.0, y + 76.0, 9.0, "GND", SILK_SOFT);
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::MixerExtInput(k), 58.0, y);
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ExtSwitchInput(k), 195.0, y + 47.0);
            self.mk(ui, pen, fx, &format!("ch{k}_on"), 250.0, y, 0.0);
            self.mk(ui, pen, fx, &format!("ch{k}_volume"), 340.0, y, 25.0);
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ChannelOut(k), 428.0, y);
        }
        // From amplifier to amplifier, past none of them.
        pen.dashed(138.0, 148.0, 138.0, 207.0);
        pen.dashed(138.0, 243.0, 138.0, 300.0);
        pen.rule(470.0, 130.0, 470.0, 318.0);
        pen.vca(497.0, 225.0);
        pen.rule(520.0, 225.0, 560.0, 225.0);
        pen.rule(560.0, 225.0, 560.0, 190.0);
        // Between the amplifier's corner and the jack.
        pen.text_w(128.0, 346.3, 9.5, 70.0, "EXTERNAL\nLEVEL CONTROL");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::ChannelLevelControl, 130.0, 382.0);
        pen.text_color(130.0, 404.0, 8.5, "0V ~ +5V", SILK_SOFT);
        pen.text(555.0, 92.0, 11.0, "TOTAL VOLUME");
        Self::manual_knob(ui, pen, 555.0, 155.0, 30.0, 0.72, Dial::Unit, "TOTAL VOLUME");
        pen.text(640.0, 73.0, 10.0, "OUTPUTS");
        pen.jack_face(640.0, 130.0, false);
        let xlr = pen.p(640.0, 225.0);
        pen.painter.circle_filled(xlr, pen.l(30.0), Color32::from_rgb(150, 152, 156));
        pen.painter.circle_filled(xlr, pen.l(24.0), Color32::from_rgb(12, 12, 13));
        for a in [210.0f32, 330.0, 90.0] {
            let a = a.to_radians();
            pen.painter.circle_filled(xlr + Vec2::new(a.cos(), a.sin()) * pen.l(11.0), pen.l(3.5), Color32::from_rgb(190, 170, 110));
        }
        pen.text_open(560.0, 268.0, 11.0, "PHONE LEVEL");
        Self::manual_knob(ui, pen, 555.0, 316.0, 24.0, 0.45, Dial::Unit, "PHONE LEVEL");
        pen.text(640.0, 292.0, 10.0, "PHONES");
        pen.jack_face(636.0, 316.0, false);
        pen.text_w(490.0, 346.3, 9.5, 68.0, "EXTERNAL\nLEVEL CONTROL");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::TotalLevelControl, 498.0, 382.0);
        pen.text_color(498.0, 404.0, 8.5, "0V ~ +5V", SILK_SOFT);

        pen.rule(5.0, 418.0, 700.0, 418.0);
        pen.rule(128.0, 418.0, 128.0, 1068.0);
        pen.rule(275.0, 418.0, 275.0, 1068.0);
        pen.rule(5.0, 628.0, 128.0, 628.0);
        pen.rule(275.0, 620.0, 700.0, 620.0);
        pen.rule(393.0, 620.0, 393.0, 1068.0);
        pen.rule(515.0, 620.0, 515.0, 1068.0);

        // JUNCTIONS
        pen.text(65.0, 432.0, 13.0, "JUNCTIONS");
        for row in 0..4u8 {
            let y = 462.0 + f32::from(row) * 44.0;
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::Junction(row + 1), 40.0, y);
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::Junction(row + 5), 96.0, y);
        }

        // SAMPLE & HOLD
        pen.text_w(65.0, 642.0, 13.0, 112.0, "SAMPLE & HOLD");
        pen.text(65.0, 662.0, 10.0, "OUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::SampleHoldOut1, 40.0, 684.0);
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::SampleHoldOut2, 90.0, 684.0);
        let clock = fx.live.get(CcTarget::Mixer, field(MIXER_FIELDS, "sh_clock").cc[0]);
        pen.led(65.0, 722.0, LED_RED, lfo_led(time, mg_hz(clock, 0.2, 40.0)));
        pen.text_open_w(65.0, 744.0, 10.5, 112.0, "CLOCK FREQUENCY", Align2::CENTER_CENTER);
        self.mk(ui, pen, fx, "sh_clock", 65.0, 792.0, 24.0);
        pen.text(52.0, 893.0, 10.0, "SYNCHRO");
        self.mk(ui, pen, fx, "sh_synchro", 104.0, 893.0, 0.0);
        pen.text(104.0, 924.0, 9.5, "ON");
        pen.text_w(65.0, 945.0, 10.0, 112.0, "SAMPLE & HOLD\nINPUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::SampleHoldIn, 62.0, 985.0);
        pen.text_color(62.0, 1012.0, 8.5, "-5V ~ +5V", SILK_SOFT);

        // GENERAL ENVELOPE GENERATOR
        pen.text_w(201.0, 429.5, 11.5, 136.0, "GENERAL\nENVELOPE GENERATOR");
        for (k, x) in [(1u8, 155.0), (2, 201.0), (3, 247.0)] {
            pen.text(x, 457.0, 9.0, &format!("OUT {k}"));
            Self::jack_at(&mut self.cables, ui, pen, fx, JackId::GegOut(k), x, 482.0);
        }
        for (name, label, y) in [("geg_delay", "DELAY", 585.0), ("geg_attack", "ATTACK", 690.0), ("geg_release", "RELEASE", 792.0)] {
            pen.text_open(198.0, y - 50.0, 11.0, label);
            self.mk(ui, pen, fx, name, 201.0, y, 24.0);
        }
        pen.text(242.0, 928.0, 10.0, "AUTO");
        self.mk(ui, pen, fx, "geg_trigger_auto", 242.0, 898.0, 0.0);
        pen.text_w(200.0, 946.0, 9.5, 140.0, "EXTERNAL TRIGGER INPUT");
        pen.text(172.0, 962.0, 9.0, "1");
        pen.text(220.0, 962.0, 9.0, "2");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::GegTriggerIn(1), 172.0, 985.0);
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::GegTriggerIn(2), 220.0, 985.0);

        // PROGRAMMER
        self.programmer(ui, pen, fx);

        // VOLTAGE PROCESSOR
        pen.text_w(334.0, 636.0, 11.0, 105.0, "VOLTAGE\nPROCESSOR");
        pen.text(334.0, 672.0, 10.0, "OUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::VoltageProcessorOut, 334.0, 696.0);
        pen.text_color(334.0, 722.0, 8.5, "-5V ~ +5V", SILK_SOFT);
        pen.text_open_w(334.0, 745.0, 10.0, 105.0, "LIMITER A", Align2::CENTER_CENTER);
        Self::manual_knob(ui, pen, 334.0, 792.0, 22.0, 0.5, Dial::Bipolar, "LIMITER A");
        pen.text_open_w(334.0, 850.0, 10.0, 105.0, "LIMITER B", Align2::CENTER_CENTER);
        Self::manual_knob(ui, pen, 334.0, 897.0, 22.0, 0.5, Dial::Bipolar, "LIMITER B");
        pen.text(334.0, 952.0, 10.0, "INPUT");
        Self::jack_at(&mut self.cables, ui, pen, fx, JackId::VoltageProcessorIn, 330.0, 985.0);
        pen.text_color(330.0, 1012.0, 8.5, "-5V ~ +5V", SILK_SOFT);

        // MIDI
        pen.text_open(455.0, 636.0, 13.0, "MIDI");
        pen.text_open_w(455.0, 668.0, 10.0, 105.0, "CHANNEL", Align2::CENTER_CENTER);
        pen.button_face(454.0, 694.0, 28.0, 24.0, Color32::from_rgb(214, 214, 210), false);
        for (label, y) in [("THRU", 800.0), ("OUT", 893.0), ("IN", 985.0)] {
            pen.text_open(452.0, y - 38.0, 10.0, label);
            pen.din(452.0, y);
        }

        // POWER and the keyboard connector. Hovering POWER says what a dim light means.
        pen.text_open(578.0, 654.0, 13.0, "POWER");
        pen.led(578.0, 692.0, LED_RED, if connected { 1.0 } else { 0.55 });
        let power = ui.interact(pen.rect(566.0, 680.0, 590.0, 704.0), ui.scope_id().with("power-led"), Sense::hover());
        power.widget_info(|| WidgetInfo::labeled(Role::Image, true, "POWER LED"));
        power.on_hover_text(if connected {
            "POWER: the synth is connected and the MIDI worker runs"
        } else {
            "POWER dim: nothing from this window reaches the synth. No synth is connected, or the MIDI worker has stalled or \
             stopped; the light beside the port picker says which."
        });
        pen.painter.circle_filled(pen.p(578.0, 746.0), pen.l(12.0), Color32::from_rgb(18, 18, 19));
        pen.painter.circle_stroke(pen.p(578.0, 746.0), pen.l(12.0), Stroke::new(pen.l(1.2), Color32::from_rgb(70, 70, 72)));
        pen.painter.rect_filled(pen.rect(562.0, 876.0, 586.0, 900.0), pen.l(2.0), Color32::from_rgb(150, 152, 156));
        pen.painter.rect_filled(pen.rect(567.0, 882.0, 581.0, 895.0), 0.0, Color32::from_rgb(12, 12, 13));
        pen.text_open(578.0, 938.0, 10.0, "TO PS-3010");
        pen.painter.rect_filled(pen.rect(548.0, 960.0, 608.0, 990.0), pen.l(4.0), Color32::from_rgb(150, 152, 156));
        pen.painter.rect_filled(pen.rect(558.0, 966.0, 598.0, 984.0), pen.l(3.0), Color32::from_rgb(30, 30, 32));
    }

    /// PROGRAMMER: 16 program buttons with LEDs, CANCEL/SET and WRITE.
    fn programmer(&mut self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>) {
        pen.text(344.0, 430.0, 13.0, "PROGRAMMER");
        pen.text(334.0, 466.0, 9.0, "CANCEL\nSET");
        pen.led(334.0, 448.0, LED_RED, 0.0);
        pen.button_face(334.0, 500.0, 28.0, 24.0, Color32::from_rgb(214, 214, 210), false);
        let armed = self.current_write_request().is_some();
        pen.text_open(334.0, 562.0, 9.5, "WRITE");
        let wresp = ui.interact(pen.rect(318.0, 576.0, 350.0, 600.0), ui.scope_id().with("front-write"), Sense::click());
        pen.button_face(334.0, 588.0, 30.0, 24.0, if armed { Color32::from_rgb(230, 40, 32) } else { Color32::from_rgb(170, 34, 28) }, wresp.hovered());
        wresp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "WRITE"));
        if wresp.on_hover_text("Review replacing the selected program with the live patch. After confirmation the workstation saves a backup, writes the settings and checks the result.").clicked() {
            fx.panel.push(PanelAction::Write);
        }
        for prog in 0..16u8 {
            let row = f32::from(prog / 8);
            let x = 393.0 + 37.6 * f32::from(prog % 8);
            let y = 500.0 + row * 88.0;
            pen.led(x, y - 40.0, LED_RED, if self.slot.program == prog { 1.0 } else { 0.0 });
            pen.text(x, y - 22.5, 9.5, &(prog + 1).to_string());
            let resp = ui.interact(pen.rect(x - 15.0, y - 12.0, x + 15.0, y + 12.0), ui.scope_id().with(("front-prog", prog)), Sense::click());
            pen.button_face(x, y, 28.0, 24.0, Color32::from_rgb(214, 214, 210), resp.hovered());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("PROG {}", prog + 1)));
            let slot = ps3300_core::hardware::ProgramSlot::new(self.slot.bank, prog);
            if resp.on_hover_ui(|ui| { ui.label(format!("Recall {}", slot.label())); }).clicked() {
                fx.panel.push(PanelAction::Program(prog));
            }
        }
    }

    /// The PS-3010 control panel left of the keys. Positions come from the
    /// keyboard photo crop, converted with `kx`/`ky`.
    fn ps_3010(&mut self, ui: &Ui, pen: &Pen, fx: &mut Fx<'_>) {
        let kx = |zx: f32| 0.943 * zx + 35.3;
        let ky = |zy: f32| 0.943 * zy + KBD_TOP - 36.7;
        let rect = pen.rect(50.0, KBD_TOP, KEYS_LEFT - 6.0, KBD_BOTTOM);
        pen.painter.rect_filled(rect, 0.0, Color32::from_rgb(30, 30, 32));
        pen.painter.line_segment([rect.left_top(), rect.right_top()], Stroke::new(pen.l(2.0), Color32::from_rgb(70, 70, 72)));
        let jacks = [
            ("TRIG\nOUT 1", JackId::KbdTrigOut(1)),
            ("TRIG\nOUT 2", JackId::KbdTrigOut(2)),
            ("TRIG\nOUT 3", JackId::KbdTrigOut(3)),
            ("SW 1", JackId::KbdSwitchOut(1)),
            ("SW 2", JackId::KbdSwitchOut(2)),
            ("SW 3", JackId::KbdSwitchOut(3)),
            ("MOMEN-\nTARY", JackId::MomentaryOut),
            ("AFTER\nTOUCH", JackId::AftertouchOut),
            ("X", JackId::XyManipulatorX),
            ("Y", JackId::XyManipulatorY),
        ];
        for (i, (label, jack)) in jacks.into_iter().enumerate() {
            let x = kx([220.0, 275.0, 330.0, 395.0, 450.0, 505.0, 565.0, 620.0, 675.0, 745.0][i]);
            if label.contains('\n') {
                pen.text_w(x, ky(52.0), 9.0, 46.0, label);
            } else {
                pen.text_open_w(x, ky(52.0), 9.0, 46.0, label, Align2::CENTER_CENTER);
            }
            Self::jack_at(&mut self.cables, ui, pen, fx, jack, x, ky(92.0));
        }
        for zx in [395.0, 450.0, 505.0] {
            pen.switch_face(kx(zx), ky(142.0), true, false, false, false);
            pen.text(kx(zx) + 19.5, ky(152.0), 8.5, "ON");
        }
        pen.text_open(kx(95.0), ky(70.0), 9.0, "DAMPER");
        pen.jack_face(kx(95.0), ky(128.0), false);
        // Begins beyond the knob's ticks and may run on between the switches and the button under them.
        pen.text_open_w(kx(280.0) + 42.0, ky(178.0), 9.5, 135.0, "KBD SELECT", Align2::LEFT_CENTER);
        Self::manual_knob(ui, pen, kx(280.0), ky(185.0), 26.0, 0.5, Dial::Ticks, "KBD SELECT");
        pen.text_open_w(kx(450.0), ky(238.0), 9.0, 150.0, "MOMENTARY", Align2::CENTER_CENTER);
        pen.painter.circle_filled(pen.p(kx(450.0), ky(210.0)), pen.l(14.0), Color32::from_rgb(12, 12, 13));
        pen.painter.circle_stroke(pen.p(kx(450.0), ky(210.0)), pen.l(14.0), Stroke::new(pen.l(2.0), Color32::from_rgb(120, 122, 126)));
        // X-Y manipulator: well, stick and the printed axes.
        let c = pen.p(kx(650.0), ky(200.0));
        pen.painter.circle_filled(c, pen.l(34.0), Color32::from_rgb(12, 12, 13));
        pen.painter.circle_stroke(c, pen.l(34.0), Stroke::new(pen.l(2.0), Color32::from_rgb(90, 90, 92)));
        pen.painter.line_segment([c, c - Vec2::new(0.0, pen.l(70.0))], Stroke::new(pen.l(7.0), Color32::from_rgb(170, 172, 176)));
        pen.painter.circle_filled(c - Vec2::new(0.0, pen.l(70.0)), pen.l(7.0), Color32::from_rgb(200, 202, 206));
        pen.polyline(&[(kx(575.0), ky(215.0)), (kx(575.0), ky(160.0)), (kx(720.0), ky(160.0))]);
        // Clear of the well's rim, halfway to PS-3010.
        pen.text(kx(650.0), ky(246.0), 9.0, "X-Y MANIPULATOR");
        for zx in [670.0, 740.0] {
            pen.knob_face(kx(zx), ky(130.0), 9.0, 0.5, Dial::Ticks, None, false);
        }
        pen.lines(kx(200.0), ky(262.0), 22.0, 56.0, "KORG", SILK, Align2::LEFT_CENTER);
        pen.lines(kx(270.0), ky(262.0), 17.0, 250.0, "POLYPHONIC  SYNTHESIZER", SILK, Align2::LEFT_CENTER);
        pen.text(kx(665.0), ky(262.0), 10.0, "PS-3010");
    }
}

/// A badge's letter size, and its height from the top of the case, in points.
///
/// On small windows the rail is shorter than the badge. The badge then
/// keeps a tighter pad and hangs down over the panel edge instead of rising
/// past the top of the case, where the central panel clips it and the 2 px
/// agent frame round the panel area would cut through its text.
fn badge_span(pen: &Pen) -> (f32, Rangef) {
    /// Clear space under the case top: the 1 px inset plus the 2 px agent frame, plus 1 px.
    const TOP_CLEAR: f32 = 4.0;
    let px = pen.l(24.0).clamp(9.0, 13.0);
    let height = px + (pen.l(CASE_TOP - 4.0) - px).clamp(4.0, 6.0);
    let top = (pen.l(CASE_TOP * 0.5) - height / 2.0).max(TOP_CLEAR);
    (px, Rangef::new(top, top + height))
}

/// How far below its printed place a unit's heading stands, in design units, so that a badge
/// hanging over the panel's edge leaves it whole. At the size the window opens with it is 0. So it
/// is where the panel is too small for a line between the badge and the section titles: letters
/// half under the badge read better than letters printed over the titles.
fn header_drop(unit: &Pen) -> f32 {
    /// From the badge to the middle of the heading, in points: half its letters and a gap.
    const CLEAR: f32 = 4.0;
    /// The least of that: half its letters alone.
    const TIGHT: f32 = 3.0;
    /// From the middle of the heading to the middle of the section titles, in points.
    const OVER_TITLES: f32 = 6.0;
    /// The middle of the section titles.
    const TITLES_Y: f32 = 78.0;
    let badge = badge_span(unit).1.max;
    let printed = unit.l(unit.dy + HEADER_Y);
    let lowest = unit.l(unit.dy + TITLES_Y) - OVER_TITLES;
    if lowest < badge + TIGHT {
        return 0.0;
    }
    ((badge + CLEAR).min(lowest) - printed).max(0.0) / unit.s
}

/// Channel badge for each unit on the walnut rail above it, in screen-size
/// type so it reads at every window size. The LED lights while the panel
/// sounds notes: cyan normally, amber while an agent job plays it.
fn unit_badges(ui: &Ui, pen: &Pen, view: &PanelView<'_>) {
    let (px, span) = badge_span(pen);
    let font = FontId::monospace(px);
    for unit in 0..4usize {
        let cx = CASE_SIDE + unit as f32 * UNIT_PITCH + 354.0;
        let text = channel_badge(unit, &view.layout);
        let shared = unit < 3 && !view.layout.multi_channel;
        let galley = pen.painter.layout_no_wrap(text.clone(), font.clone(), if shared { widgets::SILK_DIM } else { VFD_CYAN });
        let size = Vec2::new(galley.size().x + px * 2.2, span.span());
        let rect = Rect::from_center_size(pen.p(cx, 0.0) + Vec2::new(0.0, span.center()), size);
        let agent = unit < 3 && view.agent_panels[unit];
        let sounding = unit < 3 && view.sounding[unit];
        pen.painter.rect_filled(rect, 3.0, VFD_BG);
        pen.painter.rect_stroke(rect, 3.0, Stroke::new(1.0, if agent { AGENT_AMBER } else { VFD_CYAN.gamma_multiply(0.45) }), StrokeKind::Inside);
        let led = Pos2::new(rect.left() + px * 0.7, rect.center().y);
        let led_color = if agent { AGENT_AMBER } else if sounding { VFD_CYAN } else { Color32::from_gray(55) };
        pen.painter.circle_filled(led, px * 0.25, if sounding || agent { led_color } else { Color32::from_gray(55) });
        pen.painter.galley(Pos2::new(rect.left() + px * 1.4, rect.center().y - galley.size().y / 2.0), galley, VFD_CYAN);
        let resp = ui.interact(rect, ui.scope_id().with(("unit-badge", unit)), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text.as_str()));
        resp.on_hover_ui(|ui| {
            let tip = match unit {
                3 => format!("PSU-3302 mixer, program and bank messages use the Global channel, CH {}", view.layout.global_channel + 1),
                p if view.layout.multi_channel => format!("{} listens on MIDI channel {} (Multi-channel MIDI on)", PANEL_NAMES[p], p + 1),
                p => format!(
                    "Multi-channel MIDI is off: {} shares the Global channel {} with the other two panels; notes play all three",
                    PANEL_NAMES[p],
                    view.layout.global_channel + 1
                ),
            };
            ui.label(tip);
        });
    }
}

/// What the lit key colours mean, on the front rail under the keys.
fn key_legend(pen: &Pen) {
    // At least 9 points, or a little less in the lowest windows, where 9 would run the last words
    // into a screw of the rail.
    let px = pen.l(20.0).clamp(pen.l(49.0).clamp(8.5, 9.0), 12.0);
    let font = FontId::proportional(px);
    let mut at = pen.p(KEYS_LEFT + 20.0, (KBD_BOTTOM + DESIGN.y) / 2.0);
    at.x = pen.painter.text(at, Align2::LEFT_CENTER, "LIT KEYS:", font.clone(), SILK_SOFT).right() + px * 1.2;
    for (color, text) in [(KEY_AGENT, "assistant or MIDI file"), (KEY_WINDOW, "your keys in this window")] {
        pen.painter.rect_filled(Rect::from_center_size(at, Vec2::splat(px * 0.8)), 2.0, color);
        at.x = pen.painter.text(at + Vec2::new(px * 0.8, 0.0), Align2::LEFT_CENTER, text, font.clone(), SILK_SOFT).right() + px * 2.0;
    }
}

/// The 49-key keyboard. The key under the pointer sounds while the button is down, and a drag
/// across the keys moves the note with the pointer: each frame the button is held, the key under
/// it goes out as a [`PanelAction::Audition`]. Sounding notes light up in the colour of whoever
/// plays them.
fn keyboard(ui: &Ui, pen: &Pen, fx: &mut Fx<'_>, held: &[(u8, KeySource)]) {
    let (whites, blacks) = key_layout();
    let lit = |n: u8| held.iter().find(|(k, _)| *k == n).map(|(_, s)| *s);
    let kw = (KEYS_RIGHT - KEYS_LEFT) / whites.len() as f32;
    let top = KEYS_TOP;
    let white_h = KBD_BOTTOM - top - 6.0;
    let black_h = white_h * 0.62;
    let black_w = kw * 0.58;
    let area = pen.rect(KEYS_LEFT, top, KEYS_RIGHT, top + white_h);
    let resp = ui.interact(area, ui.scope_id().with("front-keys"), Sense::click_and_drag());
    let hover = resp.hover_pos();
    let black_rect = |i: usize| pen.rect(KEYS_LEFT + (i + 1) as f32 * kw - black_w / 2.0, top, KEYS_LEFT + (i + 1) as f32 * kw + black_w / 2.0, top + black_h);
    let white_rect = |i: usize| pen.rect(KEYS_LEFT + i as f32 * kw + 1.5, top, KEYS_LEFT + (i + 1) as f32 * kw - 1.5, top + white_h);
    let key_at = |p: Pos2| -> Option<u8> {
        blacks.iter().find(|(_, i)| black_rect(*i).contains(p)).map(|(n, _)| *n).or_else(|| whites.iter().enumerate().find(|(i, _)| white_rect(*i).contains(p)).map(|(_, n)| *n))
    };
    let hovered = hover.and_then(key_at);
    for (i, &n) in whites.iter().enumerate() {
        let r = white_rect(i);
        let base = match lit(n) {
            Some(KeySource::Agent) => KEY_AGENT,
            Some(KeySource::Window) => KEY_WINDOW,
            None if hovered == Some(n) => Color32::from_rgb(255, 255, 252),
            None => Color32::from_rgb(240, 240, 236),
        };
        pen.painter.rect_filled(r, pen.l(3.0), base);
        pen.painter.rect_filled(Rect::from_min_max(Pos2::new(r.left(), r.bottom() - pen.l(16.0)), r.max), pen.l(3.0), Color32::from_rgb(214, 214, 208));
        if n % 12 == 0 {
            let px = pen.l(14.0).max(8.0);
            pen.painter.text(r.center_bottom() - Vec2::new(0.0, pen.l(16.0) + px * 0.8), Align2::CENTER_CENTER, format!("C{}", n / 12 - 1), FontId::proportional(px), Color32::from_gray(80));
        }
    }
    for &(n, i) in blacks {
        let r = black_rect(i);
        let base = match lit(n) {
            Some(KeySource::Agent) => KEY_AGENT_BLACK,
            Some(KeySource::Window) => KEY_WINDOW_BLACK,
            None if hovered == Some(n) => Color32::from_rgb(50, 50, 52),
            None => Color32::from_rgb(20, 20, 21),
        };
        pen.painter.rect_filled(r.translate(Vec2::new(pen.l(2.0), pen.l(3.0))), pen.l(2.0), Color32::from_black_alpha(140));
        pen.painter.rect_filled(r, pen.l(2.0), base);
        pen.painter.rect_filled(Rect::from_min_max(Pos2::new(r.left() + pen.l(3.0), r.bottom() - pen.l(18.0)), Pos2::new(r.right() - pen.l(3.0), r.bottom() - pen.l(3.0))), pen.l(2.0), Color32::from_rgb(44, 44, 46));
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Keyboard C3 to C7"));
    // Held from the press, wherever the pointer goes, until the button comes up.
    if resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_down())
        && let Some(n) = ui.input(|i| i.pointer.latest_pos()).and_then(key_at)
    {
        fx.panel.push(PanelAction::Audition(n));
    }
    resp.on_hover_text(
        "Press a key to play it on all three panels; it sounds until you let go, and follows the pointer across the keys. \
         The computer keyboard plays too while you are not typing in a field: A S D F G H J K L for the white keys, \
         W E T Y U O P for the black ones, Z and X for an octave down or up. Lit keys: cyan is an assistant or a MIDI file, orange is this window. Keys played on the real \
         keyboard do not light.",
    );
}

// ----- keys played from the window -------------------------------------------
//
// The on-screen key under the pointer and the computer keyboard's letter rows. A key sounds from
// its press to its release. The engine holds each key for `KEY_HOLD_MS` and the window renews
// that hold every `KEY_RENEW_MS` while the key stays down, so a key whose release never comes
// stops by itself within `KEY_HOLD_MS`.
//
// A held key outlives the frame that pressed it. What ends it, or what it must survive:
// - Its release, or the pointer sliding to another key: released at once.
// - A PANIC from anywhere (PANIC, Esc, STOP, an agent, the level guard): the engine has let go of
//   every note, and a key still down stays silent until it is pressed again. A renewal can reach
//   the worker just after a PANIC it has not seen yet, so the keys that were sounding are
//   released once more when the PANIC is seen.
// - The window losing focus: every key is released, since its key-up goes to another app.
// - The window not drawing (a stall, a modal dialog): nothing renews, so the hold runs out.
// - Stage Mode: the computer keys do not play there, so a stray one cannot take the synth from an
//   agent in the middle of a performance. A key held when Stage opens is let go. The keyboard on
//   Stage's own page holds keys through here too (`stage_view`, which lists what ends those).
// - Shutdown: the MIDI worker releases every note as it ends.

/// How long the engine holds a key the window has not renewed, ms: the longest a key can sound
/// after its release was lost.
pub const KEY_HOLD_MS: u64 = 1_500;
/// How often a held key's hold is renewed, ms.
pub const KEY_RENEW_MS: u64 = 500;
/// How long one arming of the level guard covers held keys, ms; it is armed again while keys
/// stay down.
pub const KEY_GUARD_MS: u64 = 4_000;
/// Velocity of a key played from the window.
pub const KEY_VELOCITY: u8 = 100;
/// The on-screen keyboard's range, C3 to C7.
const LOWEST: u8 = 48;
const HIGHEST: u8 = 96;
/// Where A on the computer keyboard starts, and how far Z and X move it.
const START_BASE: u8 = 60;
const BASE_RANGE: (u8, u8) = (48, 84);

/// The home row plays white keys from C, the row above the black keys between them.
const QWERTY: [(Key, u8); 18] = [
    (Key::A, 0),
    (Key::W, 1),
    (Key::S, 2),
    (Key::E, 3),
    (Key::D, 4),
    (Key::F, 5),
    (Key::T, 6),
    (Key::G, 7),
    (Key::Y, 8),
    (Key::H, 9),
    (Key::U, 10),
    (Key::J, 11),
    (Key::K, 12),
    (Key::O, 13),
    (Key::L, 14),
    (Key::P, 15),
    (Key::Semicolon, 16),
    (Key::Quote, 17),
];

/// What to send this frame.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Keys to let go of now.
    pub release: Vec<u8>,
    /// Keys to hold for another `KEY_HOLD_MS`; empty when nothing is due.
    pub hold: Vec<u8>,
    /// A key went down that was not sounding.
    pub pressed: bool,
}

/// The keys the window holds between frames, and the computer keys down this frame.
#[derive(Debug)]
pub struct HeldKeys {
    sounding: Vec<u8>,
    /// Keys that were down at a PANIC; silent until released and pressed again.
    muted: Vec<u8>,
    renewed_ms: u64,
    guard_until_ms: u64,
    panic_seen: Option<u64>,
    /// The computer keys down, as last read.
    computer: Vec<u8>,
    /// The window had the focus when the keys were last read.
    focused: bool,
    /// The note A plays.
    pub base: u8,
}

impl Default for HeldKeys {
    fn default() -> Self {
        Self { sounding: Vec::new(), muted: Vec::new(), renewed_ms: 0, guard_until_ms: 0, panic_seen: None, computer: Vec::new(), focused: true, base: START_BASE }
    }
}

impl HeldKeys {
    /// Read the computer keys down in `i`, and the octave Z (down) and X (up) move to. None is
    /// down while a text field has the keyboard or a command key is held, so typing a name and
    /// Cmd+Z do not play.
    pub fn read_computer_keys(&mut self, i: &InputState, typing: bool) {
        self.focused = i.focused;
        self.computer.clear();
        if typing || i.modifiers.command || i.modifiers.ctrl || i.modifiers.alt {
            return;
        }
        if i.key_pressed(Key::Z) {
            self.base = self.base.saturating_sub(12).max(BASE_RANGE.0);
        }
        if i.key_pressed(Key::X) {
            self.base = (self.base + 12).min(BASE_RANGE.1);
        }
        let base = self.base;
        self.computer.extend(QWERTY.iter().filter(|(k, _)| i.key_down(*k)).map(|(_, step)| base + step).filter(|n| (LOWEST..=HIGHEST).contains(n)));
    }

    /// The keys down this frame: the computer keys and `pointer`, the on-screen key under a held
    /// button. None while the window does not have the focus, since their key-up would go to
    /// another app.
    pub fn wanted(&self, pointer: Option<u8>) -> Vec<u8> {
        if !self.focused {
            return Vec::new();
        }
        self.computer.iter().copied().chain(pointer).collect()
    }

    /// The keys the window holds now.
    pub fn sounding(&self) -> &[u8] {
        &self.sounding
    }

    /// A key is still down that a PANIC let go of, and is silent until it is pressed again.
    pub fn waits_for_a_press(&self) -> bool {
        !self.muted.is_empty()
    }

    /// Whether `wanted` has a key that is not sounding: the caller takes control first, and any
    /// PANIC that causes is the window's own (`accept_panic`).
    pub fn presses(&self, wanted: &[u8]) -> bool {
        wanted.iter().any(|k| !self.sounding.contains(k) && !self.muted.contains(k))
    }

    /// Every key held is to be silent until it is up and pressed again, though a hand may still be on
    /// it: gives those keys, whose next [`Self::plan`] releases them.
    pub fn mute(&mut self) -> Vec<u8> {
        self.muted.extend(&self.sounding);
        self.sounding.clone()
    }

    /// `keys` are down and something else plays them: each is silent here until it is up and pressed
    /// again, whenever that stops. The keys held before have been let go ([`Self::mute`]).
    pub fn played_elsewhere(&mut self, keys: &[u8]) {
        self.muted = keys.to_vec();
    }

    /// A PANIC the window caused itself on a press: the keys it released are pressed again by
    /// the next plan, and none is muted.
    pub fn accept_panic(&mut self, panic_count: u64) {
        if self.panic_seen != Some(panic_count) {
            self.panic_seen = Some(panic_count);
            self.sounding.clear();
        }
    }

    /// The keys down now are `wanted`; `panic_count` is the engine's. Returns what to release
    /// and what to hold, renewing a held set every `KEY_RENEW_MS`.
    pub fn plan(&mut self, mut wanted: Vec<u8>, panic_count: u64, now: u64) -> Plan {
        wanted.sort_unstable();
        wanted.dedup();
        let mut release = Vec::new();
        if self.panic_seen != Some(panic_count) {
            if self.panic_seen.is_some() {
                release = std::mem::take(&mut self.sounding);
                self.muted = wanted.clone();
            }
            self.panic_seen = Some(panic_count);
        }
        self.muted.retain(|k| wanted.contains(k));
        wanted.retain(|k| !self.muted.contains(k));
        release.extend(self.sounding.iter().filter(|k| !wanted.contains(k)));
        release.sort_unstable();
        release.dedup();
        let pressed = wanted.iter().any(|k| !self.sounding.contains(k));
        let due = now.saturating_sub(self.renewed_ms) >= KEY_RENEW_MS;
        let hold = if !wanted.is_empty() && (pressed || due || !release.is_empty()) {
            self.renewed_ms = now;
            wanted.clone()
        } else {
            Vec::new()
        };
        self.sounding = wanted;
        Plan { release, hold, pressed }
    }

    /// Whether the level guard should be armed again: on a press, and before the last arming
    /// runs out while keys are held.
    pub fn guard_due(&mut self, plan: &Plan, now: u64) -> bool {
        let due = plan.pressed || (!plan.hold.is_empty() && now + KEY_HOLD_MS >= self.guard_until_ms);
        if due {
            self.guard_until_ms = now + KEY_GUARD_MS;
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_spans_49_keys() {
        let (whites, blacks) = key_layout();
        assert_eq!(whites.len(), 29);
        assert_eq!(blacks.len(), 20);
        assert_eq!(whites.first(), Some(&48));
        assert_eq!(whites.last(), Some(&96));
    }

    #[test]
    fn mg_rates_cover_the_documented_range() {
        assert!((measured_hz(0, &MG1_HZ) - 0.08).abs() < 1e-4);
        assert!((measured_hz(127, &MG2_HZ) - 20.0).abs() < 1e-3);
        // MG2 0.3 measured 5.8 Hz; CC 38 is 0.299.
        assert!((measured_hz(38, &MG2_HZ) - 5.8).abs() < 0.2);
        assert!((mg_hz(127, 0.2, 40.0) - 40.0).abs() < 1e-3);
        assert!(lfo_led(0.25, 1.0) > 0.4);
        assert!((lfo_led(0.0, 50.0) - 0.6).abs() < 1e-6);
    }

    #[test]
    fn design_canvas_holds_four_units_and_the_case() {
        let right = CASE_SIDE + 3.0 * UNIT_PITCH + 695.0;
        assert!(right <= DESIGN.x - CASE_SIDE + 1.0, "{right}");
    }

    #[test]
    fn a_key_holds_from_press_to_release_and_renews_while_down() {
        let mut k = HeldKeys::default();
        let p = k.plan(vec![60], 0, 1_000);
        assert_eq!(p, Plan { release: vec![], hold: vec![60], pressed: true });
        assert_eq!(k.plan(vec![60], 0, 1_100), Plan::default(), "nothing to send until a renewal is due");
        assert_eq!(k.plan(vec![60], 0, 1_000 + KEY_RENEW_MS).hold, vec![60], "renewed while down");
        assert_eq!(k.plan(vec![], 0, 1_600), Plan { release: vec![60], hold: vec![], pressed: false });
    }

    #[test]
    fn sliding_to_another_key_releases_the_first() {
        let mut k = HeldKeys::default();
        k.plan(vec![60], 0, 0);
        assert_eq!(k.plan(vec![62], 0, 10), Plan { release: vec![60], hold: vec![62], pressed: true });
        assert_eq!(k.plan(vec![62, 64], 0, 20), Plan { release: vec![], hold: vec![62, 64], pressed: true });
        assert_eq!(k.plan(vec![64], 0, 30), Plan { release: vec![62], hold: vec![64], pressed: false }, "the rest is held again");
    }

    #[test]
    fn a_panic_silences_keys_still_down_until_pressed_again() {
        let mut k = HeldKeys::default();
        k.plan(vec![60, 64], 0, 0);
        let p = k.plan(vec![60, 64], 1, 600);
        assert_eq!(p, Plan { release: vec![60, 64], hold: vec![], pressed: false }, "released again, never renewed");
        assert_eq!(k.plan(vec![60, 64], 1, 5_000), Plan::default(), "still down, still silent");
        assert_eq!(k.plan(vec![64], 1, 5_100), Plan::default());
        assert_eq!(k.plan(vec![60, 64], 1, 5_200), Plan { release: vec![], hold: vec![60], pressed: true }, "60 was let go and pressed again");
    }

    #[test]
    fn the_windows_own_panic_on_a_press_mutes_nothing() {
        let mut k = HeldKeys::default();
        k.plan(vec![], 0, 0);
        assert!(k.presses(&[60]));
        k.accept_panic(1);
        assert_eq!(k.plan(vec![60], 1, 10), Plan { release: vec![], hold: vec![60], pressed: true });
    }

    /// The window driven as a person would: the pointer on the on-screen keys, the computer keys,
    /// the knob under the pointer. Keys play a fake synth, whose received bytes are what reached
    /// MIDI.
    mod window {
        use std::path::PathBuf;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use eframe::egui::{self, Key, Pos2, Rect};
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use ps3300_core::preset::PresetLibrary;
        use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, EngineStatus, FakeSynth, WireLayout};

        use super::super::KEY_HOLD_MS;
        use crate::app::activity::{AgentNotes, OwnRuns};
        use crate::app::{DEFAULT_WINDOW, MIN_WINDOW, Ps3300App};

        /// Frames to run so layout settles.
        const SETTLE: usize = 8;
        const C4: u8 = 60;
        const OFFLINE_KEY: &str = "Synth not connected: nothing sounded";

        /// A library directory of the test's own, removed when dropped.
        struct Dir(PathBuf);

        impl Dir {
            fn new(tag: &str) -> Self {
                Self(ps3300_core::test_dir::fresh(&format!("window-keys-{tag}")))
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn window(engine: Arc<Engine>, dir: &Dir) -> Harness<'static, Ps3300App> {
            let [w, h] = DEFAULT_WINDOW;
            let lib = PresetLibrary::new(dir.0.clone());
            Harness::builder().with_size((w, h)).build_eframe(move |cc| Ps3300App::new(None, cc, engine, lib, 3300, true))
        }

        fn fake_engine() -> (Arc<Engine>, FakeSynth) {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            (engine, fake)
        }

        /// Note-ons and note-offs for `note` the fake synth has received, any channel.
        fn notes(fake: &FakeSynth, note: u8) -> (usize, usize) {
            let wire = fake.received();
            let on = wire.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[1] == note && m[2] > 0).count();
            let off = wire.iter().filter(|m| m.len() == 3 && (m[0] & 0xF0 == 0x80 || (m[0] & 0xF0 == 0x90 && m[2] == 0)) && m[1] == note).count();
            (on, off)
        }

        /// Where C4 sits on the on-screen keyboard: the eighth white key, low on it, below the
        /// black keys.
        fn c4(h: &Harness<'_, Ps3300App>) -> Pos2 {
            let r = h.get_by_label("Keyboard C3 to C7").rect();
            let white = r.width() / 29.0;
            Pos2::new(r.left() + 7.5 * white, r.bottom() - r.height() * 0.15)
        }

        /// Run frames in real time for `ms`, as the window does while a key is held.
        fn hold_for(h: &mut Harness<'_, Ps3300App>, ms: u64) {
            let until = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < until {
                h.step();
                std::thread::sleep(Duration::from_millis(40));
            }
        }

        /// Step the window until `done`, up to `ms`.
        fn step_until(h: &mut Harness<'_, Ps3300App>, ms: u64, mut done: impl FnMut() -> bool) -> bool {
            let until = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < until {
                h.step();
                if done() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            done()
        }

        fn press(h: &mut Harness<'_, Ps3300App>, at: Pos2) {
            h.hover_at(at);
            h.step();
            h.drag_at(at);
            h.step();
        }

        /// A key pressed on screen sounds at once and goes on sounding while held, well past the
        /// old 600 ms click, then stops when the button comes up. Seen failing with the keyboard
        /// acting on a click: no note-on until the release.
        #[test]
        fn a_held_key_sounds_from_press_to_release() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("held");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            let at = c4(&h);
            press(&mut h, at);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "note-on at the press: {:?}", fake.received());
            hold_for(&mut h, 1_600);
            assert_eq!(notes(&fake, C4).1, 0, "still sounding while held: {:?}", fake.received());
            h.drop_at(at);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).1 > 0), "note-off at the release");
            let (on, _) = notes(&fake, C4);
            assert_eq!(on, 3, "struck once on each panel, never again while renewed");
            engine.shutdown();
        }

        /// A key whose release never comes (the window stops drawing) stops by itself within the
        /// hold. Seen failing with the hold at the engine's longest, 15 s: no note-off came.
        #[test]
        fn a_stuck_key_stops_by_itself() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("stuck");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            let at = c4(&h);
            press(&mut h, at);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "the key sounds");
            // No more frames: nothing renews the hold. The limit is fixed here, not read from the
            // hold, so a hold made longer fails this test.
            const LIMIT_MS: u64 = 2_500;
            const { assert!(KEY_HOLD_MS < LIMIT_MS) };
            let until = Instant::now() + Duration::from_millis(LIMIT_MS);
            while Instant::now() < until && notes(&fake, C4).1 == 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(notes(&fake, C4).1 > 0, "no note-off {LIMIT_MS} ms after the last frame");
            engine.shutdown();
        }

        /// A PANIC while a key is held silences it, and the held key stays silent: the renewals
        /// that follow do not strike it again. The key is held on the computer keyboard, since
        /// Esc also ends a pointer press. Seen failing with the window renewing through the
        /// PANIC: the key sounded again within one renewal.
        #[test]
        fn a_panic_mid_hold_keeps_the_key_silent() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("panic");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            h.key_down(Key::A);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "the key sounds");
            let before = notes(&fake, C4).0;
            h.key_press(Key::Escape);
            assert!(step_until(&mut h, 500, || engine.panic_count() > 0), "Esc sent PANIC");
            hold_for(&mut h, 1_500);
            assert_eq!(notes(&fake, C4).0, before, "not struck again while still held: {:?}", fake.received());
            h.key_up(Key::A);
            h.run_steps(2);
            h.key_down(Key::A);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > before), "pressed again, it sounds again");
            h.key_up(Key::A);
            h.run_steps(2);
            engine.shutdown();
        }

        /// The window losing focus lets go of a held key: its release would go to another app.
        /// Seen failing with the focus not read: the key went on sounding.
        #[test]
        fn losing_focus_releases_a_held_key() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("focus");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            let at = c4(&h);
            press(&mut h, at);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "the key sounds");
            // As the windowing layer reports it: the event, and the flag it keeps until focus
            // returns.
            h.event(egui::Event::WindowFocused(false));
            h.input_mut().focused = false;
            assert!(step_until(&mut h, 300, || notes(&fake, C4).1 > 0), "released when the window lost focus");
            engine.shutdown();
        }

        /// The computer keys play when no text field has the keyboard, and type when one has.
        /// Seen failing with the text field not checked: typing "a" in the preset name played C4.
        #[test]
        fn computer_keys_play_only_while_no_text_field_has_focus() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("qwerty");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            h.key_down(Key::A);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "A plays C4");
            h.key_up(Key::A);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).1 > 0), "and lets go of it");
            let played = notes(&fake, C4).0;
            let field = h.query_all_by_role(egui::accesskit::Role::TextInput).next().expect("the preset name field").rect().center();
            h.hover_at(field);
            h.step();
            h.drag_at(field);
            h.drop_at(field);
            h.run_steps(2);
            assert!(h.ctx.egui_wants_keyboard_input(), "the name field has the keyboard");
            h.key_down(Key::A);
            hold_for(&mut h, 300);
            h.key_up(Key::A);
            h.run_steps(2);
            assert_eq!(notes(&fake, C4).0, played, "typing played nothing: {:?}", fake.received());
            engine.shutdown();
        }

        /// A key pressed with no synth says so. Seen failing with the result dropped: no notice.
        #[test]
        fn a_key_pressed_with_no_synth_says_nothing_sounded() {
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("offline");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            let at = c4(&h);
            press(&mut h, at);
            h.run_steps(2);
            assert_eq!(h.state().test_notice().as_deref(), Some(OFFLINE_KEY));
            h.drop_at(at);
            h.run_steps(2);
            engine.shutdown();
        }

        /// In the MIDI mode mismatch the port is open and a key reaches the synth, so it is not
        /// said to have sounded nothing. Seen failing with only a port that reads connected
        /// counted as a synth: the key sounded and the notice said it had not.
        #[test]
        fn a_key_in_the_mode_mismatch_sounds_and_says_no_synth_is_missing() {
            let (engine, fake) = fake_engine();
            let dir = Dir::new("mismatch");
            let mut h = window(engine.clone(), &dir);
            let mut status = engine.status();
            status.midi_enabled = true;
            status.connection = ConnectionStatus::SingleChannelWarning { port_name: "PS-3300 MIDI 1".into() };
            h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
            h.run_steps(SETTLE);
            let at = c4(&h);
            press(&mut h, at);
            assert!(step_until(&mut h, 500, || notes(&fake, C4).0 > 0), "the key reached the synth: {:?}", fake.received());
            assert_ne!(h.state().test_notice().as_deref(), Some(OFFLINE_KEY), "a key that reached the synth");
            let _ = h.get_by_label_contains("MIDI MODE MISMATCH");
            h.drop_at(at);
            h.run_steps(2);
            engine.shutdown();
        }

        /// A channel volume's knob stands still at its setting while a mode moves the level under it,
        /// and turning it sets the most the mode reaches. A switch clicked off stays off.
        #[test]
        fn a_volume_knob_stands_at_its_setting_while_a_mode_moves_under_it() {
            use egui_kittest::kittest::NodeT;
            use ps3300_core::cc::mixer;
            use ps3300_core::hardware::{CcTarget, HardwarePatch};
            const M: CcTarget = CcTarget::Mixer;
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("volume-knob");
            engine.write(|s| {
                let mut sound = HardwarePatch::default();
                mixer::CH_VOLUME.into_iter().for_each(|cc| sound.set(M, cc, 80));
                mixer::CH_ON.into_iter().for_each(|cc| sound.set(M, cc, 127));
                s.load_patch("sound", sound);
                s.begin_run();
            });
            let mode = |v: u8| engine.write(|s| s.set_run_ccs(&[(M, mixer::CH1_VOLUME, v), (M, mixer::CH2_ON, 127)]));
            let live = |cc| engine.live_patch().get(M, cc);
            let mut h = window(engine.clone(), &dir);
            // Where the knob reads it stands, and the CC the orange dot drawn beside it points at.
            let knob = |h: &Harness<'_, Ps3300App>| {
                let node = h.get_by_label("PSU-3302 CH-1 VOLUME");
                let rect = node.rect();
                let dot = h.output().shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Circle(c) if c.fill == crate::widgets::KORG_ORANGE && rect.contains(c.center) => Some(c.center - rect.center()),
                    _ => None,
                });
                // The dial starts at the lower left and turns three quarters of a circle.
                let cc = dot.map(|d| ((d.angle().to_degrees() + 225.0).rem_euclid(360.0) / 270.0 * 127.0).round() as u8);
                (node.accesskit_node().numeric_value(), cc)
            };
            for level in [10, 100] {
                mode(level);
                h.run_steps(SETTLE);
                assert_eq!(knob(&h), (Some(80.0), Some(level)));
            }
            let at = h.get_by_label("PSU-3302 CH-1 VOLUME").rect().center();
            h.hover_at(at);
            h.run_steps(2);
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
            mode(127);
            h.run_steps(2);
            assert_eq!(live(mixer::CH1_VOLUME), 72, "one arrow press under 80 is the most now");
            assert_eq!(knob(&h).0, Some(72.0));
            h.get_by_label("PSU-3302 CH-2 SIGNAL").click();
            h.run_steps(2);
            mode(127);
            assert_eq!(live(mixer::CH2_ON), 0, "the mode does not switch it on again");
            // Turned with no mode on, a volume limits the next one.
            engine.write(|s| drop(s.end_run()));
            let at = h.get_by_label("PSU-3302 CH-3 VOLUME").rect().center();
            h.hover_at(at);
            h.run_steps(2);
            h.key_press(Key::ArrowDown);
            h.run_steps(2);
            engine.write(|s| {
                s.begin_run();
                s.set_run_ccs(&[(M, mixer::CH3_VOLUME, 127)]);
            });
            assert_eq!(live(mixer::CH3_VOLUME), 72, "the most the next mode reaches");
            engine.shutdown();
        }

        /// Any other knob a mode moves is drawn where it sounds, and where the player has it once the
        /// mode is over. Seen failing with the panel drawing the player's own sound: the knob stood still.
        #[test]
        fn a_knob_a_mode_moves_turns_on_the_panel() {
            use egui_kittest::kittest::NodeT;
            use ps3300_core::cc::panel;
            use ps3300_core::hardware::CcTarget;
            const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("mode-knob");
            engine.write(|s| {
                s.set_cc_live(CUTOFF.0, CUTOFF.1, 90);
                s.begin_run();
            });
            let mut h = window(engine.clone(), &dir);
            let drawn = |h: &Harness<'_, Ps3300App>| h.get_by_label("LEFT CUT OFF FREQ").accesskit_node().numeric_value();
            for at in [20, 110] {
                engine.write(|s| s.set_run_ccs(&[(CUTOFF.0, CUTOFF.1, at)]));
                h.run_steps(SETTLE);
                assert_eq!(drawn(&h), Some(f64::from(at)));
            }
            engine.write(|s| drop(s.end_run()));
            h.run_steps(SETTLE);
            assert_eq!(drawn(&h), Some(90.0));
            engine.shutdown();
        }

        /// A panel macro sets what its name says, also where a mode has moved a control off a value the
        /// player's own sound has already.
        #[test]
        fn a_panel_macro_sets_what_a_mode_has_moved() {
            use ps3300_core::cc::panel;
            use ps3300_core::hardware::CcTarget;
            const FINE: (CcTarget, u8) = (CcTarget::Panel(1), panel::SG_FINE);
            const POT: (CcTarget, u8) = (CcTarget::Panel(1), panel::TEMPERAMENT[3]);
            const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(1), panel::DLPF_CUTOFF);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("mode-macro");
            let own = engine.live_patch();
            engine.write(|s| s.begin_run());
            let mut h = window(engine.clone(), &dir);
            let mut left = Vec::new();
            for (button, sets) in [("Reset Pitch", vec![FINE, POT]), ("Init Panels", vec![FINE, POT, CUTOFF]), ("Copy LEFT to CENTER and RIGHT", vec![FINE, POT, CUTOFF]), ("Equal Temp", vec![POT])] {
                engine.write(|s| {
                    drop(s.end_run());
                    s.begin_run();
                    s.set_run_ccs(&[(FINE.0, FINE.1, 90), (POT.0, POT.1, 90), (CUTOFF.0, CUTOFF.1, 5)]);
                });
                for label in ["Macros", button] {
                    h.run_steps(SETTLE);
                    h.get_by_label(label).click();
                }
                h.run_steps(SETTLE);
                left.extend(sets.iter().filter(|c| engine.live_patch().get(c.0, c.1) != own.get(c.0, c.1)).map(|c| (button, c.1)));
            }
            engine.shutdown();
            assert_eq!(left, []);
        }

        /// The drawn instrument at one window size: the ink of every line of print, the knobs and
        /// switches, and the channel badges.
        struct Drawn {
            print: Vec<(String, Rect)>,
            controls: Vec<Rect>,
            badges: Vec<Rect>,
            /// The letters of each line of `print`, without the half pixel at their edge.
            letters: Vec<Vec<Rect>>,
            /// The letter size of each line of `print`, in points.
            sizes: Vec<f32>,
            marks: Vec<Mark>,
            /// Points for one design unit.
            scale: f32,
        }

        /// Something drawn on the panel that lettering keeps clear of.
        #[derive(Debug, Clone, Copy)]
        enum Mark {
            /// A printed line or a tick, and half its width.
            Line(Pos2, Pos2, f32),
            /// A knob, a jack, a lamp, the stick's well: its centre and its rim.
            Round(Pos2, f32),
            /// A switch or a button.
            Block(Rect),
        }

        impl Mark {
            fn meets(self, letter: Rect) -> bool {
                match self {
                    Self::Line(a, b, half) => crosses(letter.expand(half), a, b),
                    Self::Round(centre, r) => centre.clamp(letter.min, letter.max).distance(centre) < r,
                    Self::Block(at) => at.intersects(letter),
                }
            }
        }

        /// Whether the line from a to b has a point inside `r`.
        fn crosses(r: Rect, a: Pos2, b: Pos2) -> bool {
            let (mut enters, mut leaves) = (0.0f32, 1.0f32);
            for (from, to, min, max) in [(a.x, b.x, r.left(), r.right()), (a.y, b.y, r.top(), r.bottom())] {
                let run = to - from;
                if run.abs() < 1e-4 {
                    if from <= min || from >= max {
                        return false;
                    }
                    continue;
                }
                let (near, far) = ((min - from) / run, (max - from) / run);
                enters = enters.max(near.min(far));
                leaves = leaves.min(near.max(far));
            }
            enters < leaves
        }

        /// What lettering keeps clear of in one shape. Wood, panels, glows, shadows and the keys are
        /// ground to print on.
        fn marks_of(shape: &egui::Shape, scale: f32, marks: &mut Vec<Mark>) {
            use crate::app::panel_pen::{SILK, SILK_SOFT};
            let printed = |color: egui::Color32| color == SILK || color == SILK_SOFT;
            match shape {
                egui::Shape::LineSegment { points: [a, b], stroke } if printed(stroke.color) => marks.push(Mark::Line(*a, *b, stroke.width / 2.0)),
                egui::Shape::Path(p) => {
                    let egui::epaint::ColorMode::Solid(color) = p.stroke.color else { return };
                    if printed(color) {
                        let closing = p.closed.then(|| [p.points[p.points.len() - 1], p.points[0]]);
                        marks.extend(p.points.windows(2).map(|w| [w[0], w[1]]).chain(closing).map(|[a, b]| Mark::Line(a, b, p.stroke.width / 2.0)));
                    } else if p.points.len() == 6 {
                        let across = Rect::from_points(&p.points);
                        marks.push(Mark::Round(across.center(), across.width().max(across.height()) / 2.0));
                    }
                }
                egui::Shape::Circle(c) if c.fill.a() == 255 || c.stroke.width > 0.0 => marks.push(Mark::Round(c.center, c.radius + c.stroke.width / 2.0)),
                egui::Shape::Rect(r) if r.fill.a() == 255 && r.rect.width().max(r.rect.height()) < 64.0 * scale => marks.push(Mark::Block(r.rect)),
                _ => {}
            }
        }

        fn drawn_at(size: [f32; 2]) -> Drawn {
            drawn_on(size, 1.0)
        }

        /// The same on a screen of `ppp` pixels a point.
        fn drawn_on(size: [f32; 2], ppp: f32) -> Drawn {
            use crate::app::panel_pen::{KNOB, SLOT};
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new(&format!("print-{}", size[0]));
            let (e, lib) = (engine.clone(), PresetLibrary::new(dir.0.clone()));
            let mut h = Harness::builder().with_size((size[0], size[1])).with_pixels_per_point(ppp).build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true));
            h.run_steps(SETTLE);
            let badges: Vec<Rect> = ["LEFT  CH 1", "CENTER  CH 2", "RIGHT  CH 3", "MIXER  CH 1"].iter().map(|b| h.get_by_label(b).rect()).collect();
            let top = badges[0].top();
            let keys = h.get_by_label("Keyboard C3 to C7").rect();
            let scale = keys.width() / (super::super::KEYS_RIGHT - super::super::KEYS_LEFT);
            let (mut print, mut controls, mut letters, mut sizes, mut marks) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for clipped in &h.output().shapes {
                let covers = clipped.shape.visual_bounding_rect();
                // A badge's lamp is part of the badge.
                let on_badge = badges.iter().any(|b| b.contains_rect(covers));
                if covers.top() >= top && !keys.contains_rect(covers) && !on_badge {
                    marks_of(&clipped.shape, scale, &mut marks);
                }
                match &clipped.shape {
                    egui::Shape::Text(t) => {
                        for row in &t.galley.rows {
                            let at = t.pos.to_vec2() + row.pos.to_vec2();
                            let ink = row.visuals.mesh_bounds.translate(at);
                            if ink.top() >= top {
                                print.push((row.text(), ink));
                                sizes.push(t.galley.job.sections[0].format.font_id.size);
                                // A letter's box is whole pixels; of the outer ones the letter covers a part.
                                let letter = |corners: &[egui::epaint::Vertex]| Rect::from_points(&[corners[0].pos + at, corners[3].pos + at]).shrink(0.5 / ppp);
                                letters.push(row.visuals.mesh.vertices.chunks(4).map(letter).collect());
                            }
                        }
                    }
                    egui::Shape::Circle(c) if c.fill == KNOB => controls.push(Rect::from_center_size(c.center, egui::Vec2::splat(c.radius * 2.0))),
                    egui::Shape::Rect(r) if r.fill == SLOT => controls.push(r.rect),
                    _ => {}
                }
            }
            engine.shutdown();
            Drawn { print, controls, badges, letters, sizes, marks, scale }
        }

        /// Every place where lettering of the panel touches something, by what touches what. The same
        /// place on two panels is one.
        fn touching(Drawn { print, letters, marks, .. }: &Drawn) -> std::collections::BTreeSet<String> {
            let mut here = std::collections::BTreeSet::new();
            for (i, row) in letters.iter().enumerate() {
                let (text, ink) = &print[i];
                for mark in marks {
                    if mark.meets(*ink) && row.iter().any(|l| mark.meets(*l)) {
                        let what = match mark {
                            Mark::Line(..) => "a line",
                            Mark::Round(..) => "a rim",
                            Mark::Block(_) => "a switch",
                        };
                        here.insert(format!("{text} meets {what}"));
                    }
                }
                for (other, (said, at)) in letters.iter().zip(print).skip(i + 1) {
                    if at.intersects(*ink) && row.iter().any(|l| other.iter().any(|o| o.intersects(*l))) {
                        here.insert(format!("{text} meets {said}"));
                    }
                }
            }
            here
        }

        /// No lettering of the panel touches a line, a rim, a switch or other lettering: at the size the
        /// window opens with, at two middle sizes, and at the least window and every five points lower that
        /// message lines over the panel stand for, down to a height of 420, on a screen of one and of two
        /// pixels a point. Where a unit is less than `LETTERING_SCALE` pixels there is no lettering to
        /// touch anything. A unit's heading may go under its badge at the lowest heights, as
        /// `a_heading_stands_clear_of_the_channel_badge` says.
        ///
        /// Seen failing with "MG1" and "X-Y MANIPULATOR" put back where they stood ("MG1 meets a line",
        /// "X-Y MANIPULATOR meets a rim"), with letters raised past their widths again ("CUT OFF FREQ
        /// meets a line", "EXTERNAL meets EXTERNAL") and with the names round a switch at their full
        /// size ("SAW 2 meets REC"), and with the panel lettered at every scale ("X-Y MANIPULATOR meets
        /// PS-3010").
        #[test]
        fn no_lettering_touches_a_line_a_rim_or_other_lettering() {
            let mut met = Vec::new();
            for lines in (0..=180).step_by(5) {
                met.extend([1.0, 2.0].map(|ppp| ([MIN_WINDOW[0], MIN_WINDOW[1] - lines as f32], ppp)));
            }
            met.extend([[1180.0, 760.0], [1400.0, 884.0], DEFAULT_WINDOW].into_iter().flat_map(|size| [(size, 1.0), (size, 2.0)]));
            let met: Vec<_> = met
                .into_iter()
                .filter_map(|(size, ppp)| {
                    let drawn = drawn_on(size, ppp);
                    assert!(drawn.marks.len() > 1000, "{} marks", drawn.marks.len());
                    let lettered = drawn.scale * ppp >= super::super::LETTERING_SCALE;
                    // Without lettering: the badges, the C of each octave and the words on the rail.
                    assert!(if lettered { drawn.print.len() > 300 } else { drawn.print.len() < 15 }, "{size:?} at {ppp}: {} lines", drawn.print.len());
                    let mut here = touching(&drawn);
                    if drawn.scale < 0.2 {
                        here.retain(|place| !place.contains("  CH "));
                    }
                    let places: Vec<_> = here.iter().map(String::as_str).collect();
                    (!here.is_empty()).then(|| format!("{size:?} at {ppp}, {:.3} points a unit: {} places: {}", drawn.scale, here.len(), places.join(", ")))
                })
                .collect();
            assert!(met.is_empty(), "{}", met.join("\n"));
        }

        /// A label with open ground round it keeps the least readable size, 4.5 points, in the least
        /// window and with message lines over the panel there. Seen failing with these labels held to
        /// the growth of the crowded ones: DAMPER at 3.32 points. And with TEMPERAMENT ADJUST held to 120
        /// units: 3.26 points. CLOCK FREQUENCY is not here: the lines beside it leave no room for 4.5.
        #[test]
        fn a_label_with_room_keeps_a_readable_size() {
            const OPEN: [&str; 12] =
                ["DAMPER", "KBD SELECT", "MOMENTARY", "PEAK", "EXPAND", "LIMITER A", "LIMITER B", "X", "Y", "DELAY", "POWER", "TEMPERAMENT ADJUST"];
            let mut small = Vec::new();
            for lines in [0.0, 60.0, 100.0, 140.0] {
                let Drawn { print, sizes, .. } = drawn_at([MIN_WINDOW[0], MIN_WINDOW[1] - lines]);
                for name in OPEN {
                    let size = print.iter().zip(&sizes).filter(|((text, _), _)| text == name).map(|(_, px)| *px).fold(f32::INFINITY, f32::min);
                    if !(4.49..20.0).contains(&size) {
                        small.push(format!("{name} at {size:.2} points with {lines} points of lines"));
                    }
                }
            }
            assert!(small.is_empty(), "{}", small.join("\n"));
        }

        /// The headings under the channel badges are whole, though a badge hangs down over the
        /// panel's edge in a small window, and stand clear of the section titles under them. Where
        /// lines of cords and warnings leave no room for both, the titles stay whole.
        #[test]
        fn a_heading_stands_clear_of_the_channel_badge() {
            // Lines of cords and warnings take their room from the panel: the first three stand
            // for the least window with more and more of them.
            let least = |lines: f32| [MIN_WINDOW[0], MIN_WINDOW[1] - lines];
            for (size, room) in [
                (least(140.0), false),
                (least(100.0), false),
                (least(60.0), true),
                (MIN_WINDOW, true),
                ([1100.0, 700.0], true),
                ([1280.0, 800.0], true),
                (DEFAULT_WINDOW, true),
            ] {
                let Drawn { print, badges, .. } = drawn_at(size);
                let headings: Vec<_> = print.iter().filter(|(text, _)| text == "KORG" || text == "POLYPHONIC SYNTHESIZER" || text.starts_with("PSU-")).collect();
                assert!(headings.len() >= 12, "{headings:?}");
                for (text, ink) in headings {
                    let near = badges.iter().find(|b| b.expand(0.5).intersects(*ink));
                    assert!(near.is_none() || !room, "{size:?}: {text} at {ink:?} meets the badge at {near:?}");
                    let under = print.iter().find(|(_, other)| other.top() > ink.top() + 2.0 && ink.intersects(*other));
                    assert!(under.is_none(), "{size:?}: {text} at {ink:?} meets {under:?}");
                }
            }
        }

        /// The hover text of a knob, a tuning knob and the badge itself name the panel LEFT, CENTER
        /// or RIGHT.
        #[test]
        fn a_panel_goes_by_the_word_on_its_badge() {
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("panel-names");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            for (p, panel) in ["LEFT", "CENTER", "RIGHT"].into_iter().enumerate() {
                let badge = format!("{panel}  CH {}", p + 1);
                for (at, tip) in [
                    (format!("{panel} CUT OFF FREQ"), format!("{panel} CUT OFF FREQ: ")),
                    (format!("{panel} temperament C"), format!("{panel} TEMPERAMENT C: ")),
                    (badge, format!("{panel} listens on MIDI channel {}", p + 1)),
                ] {
                    let place = h.query_by_label(&at).unwrap_or_else(|| panic!("nothing is named {at}")).rect().center();
                    h.hover_at(place);
                    h.run_steps(40);
                    assert!(h.query_by_label_contains(&tip).is_some(), "no hover text says {tip}");
                }
            }
            engine.shutdown();
        }

        /// On one shared MIDI channel the badge's hover text names the panel by its word too.
        #[test]
        fn a_shared_channel_badge_names_its_panel_by_the_same_word() {
            let layout = WireLayout { global_channel: 0, multi_channel: false };
            let engine = Engine::start(EngineConfig { midi_enabled: false, layout, ..Default::default() });
            let dir = Dir::new("shared-badge");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            for panel in ["LEFT", "CENTER", "RIGHT"] {
                h.hover_at(h.get_by_label(&format!("{panel}  shared CH 1")).rect().center());
                h.run_steps(40);
                let tip = format!("off: {panel} shares the Global channel 1 with the other two panels");
                assert!(h.query_by_label_contains(&tip).is_some(), "no hover text says {tip}");
            }
            engine.shutdown();
        }

        /// The names Undo gives for a turned knob and a turned tuning knob begin with the panel's word.
        #[test]
        fn undo_names_the_panel_by_the_word_on_its_badge() {
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("undo-names");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            for panel in ["LEFT", "CENTER", "RIGHT"] {
                for name in [format!("{panel} CUT OFF FREQ"), format!("{panel} temperament C")] {
                    h.hover_at(h.get_by_label(&name).rect().center());
                    h.run_steps(2);
                    h.key_press(Key::ArrowUp);
                    h.run_steps(SETTLE);
                    assert_eq!(engine.read(|s| s.history.recent_labels(1)), [name]);
                }
            }
            engine.shutdown();
        }

        /// No knob and no switch stands on the panel's lettering at the size the window opens with.
        #[test]
        fn no_label_meets_a_knob_or_a_switch() {
            let Drawn { print, controls, .. } = drawn_at(DEFAULT_WINDOW);
            assert!(print.len() > 300 && controls.len() > 150, "{} lines, {} controls", print.len(), controls.len());
            // A knob is round: its corners are free.
            let covers = |control: &Rect, ink: &Rect| {
                let near = control.center().clamp(ink.min, ink.max);
                if (control.width() - control.height()).abs() < 0.1 { near.distance(control.center()) < control.width() / 2.0 } else { control.intersects(*ink) }
            };
            let hidden: Vec<_> = print.iter().filter_map(|(text, ink)| controls.iter().find(|c| covers(c, ink)).map(|c| format!("{text} at {ink:?} meets {c:?}"))).collect();
            assert!(hidden.is_empty(), "{}", hidden.join("\n"));
        }

        /// MODULATION GENERATOR 1 and the ON of the switch beside it read as two labels.
        #[test]
        fn the_generators_title_stands_apart_from_the_on_beside_it() {
            let Drawn { print, .. } = drawn_at(DEFAULT_WINDOW);
            let titles: Vec<_> = print.iter().filter(|(text, _)| text == "MODULATION GENERATOR 1").collect();
            assert_eq!(titles.len(), 3);
            for (_, title) in titles {
                let on = print.iter().filter(|(text, ink)| text == "ON" && ink.y_range().contains(title.center().y) && ink.left() > title.left());
                let gap = on.map(|(_, ink)| ink.left() - title.right()).fold(f32::INFINITY, f32::min);
                assert!((6.0..40.0).contains(&gap), "{gap} points between them");
            }
        }

        /// Every control of what the person keeps says so by its name and in its hover, its mixer
        /// channel too, and no other control does. The picture shows the bar on them.
        fn kept_is_marked([w, height]: [f32; 2], picture: &str) {
            use std::collections::BTreeSet;

            use egui_kittest::kittest::NodeT;
            use ps3300_core::cc::{PITCH_CLASS_NAMES, mixer, panel};
            use ps3300_core::hardware::CcTarget;
            use ps3300_core::keep::Pin;
            use ps3300_core::semantic::{MIXER_FIELDS, PANEL_FIELDS};

            const KEPT: &str = ", kept as it is";
            let kept = [
                Pin::Panel(1),
                Pin::Attack(0),
                Pin::Control(CcTarget::Panel(2), panel::TEMPERAMENT[0]),
                Pin::Control(CcTarget::Mixer, mixer::SH_CLOCK),
            ];
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new(picture);
            let status = EngineStatus {
                connection: ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() },
                midi_enabled: true,
                available_ports: vec!["PS-3300 MIDI 1".into()],
                ..engine.status()
            };
            let (e, lib) = (engine.clone(), PresetLibrary::new(dir.0.clone()));
            let app = Harness::builder().with_size((w, height)).with_pixels_per_point(1.0).wgpu();
            let mut h = app.build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true));
            h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
            h.run_steps(SETTLE);
            let marked = |h: &Harness<'_, Ps3300App>| h.query_all_by_label_contains(KEPT).filter_map(|n| n.accesskit_node().label()).collect::<BTreeSet<_>>();
            assert_eq!(marked(&h), BTreeSet::new());

            engine.write(|s| assert!(kept.into_iter().all(|pin| s.keep(pin))));
            h.run_steps(SETTLE);
            let covered = |target, cc| kept.iter().any(|p| p.covers(target, cc));
            let mut names = BTreeSet::new();
            for (p, scope) in super::super::SCOPES.iter().enumerate().take(3) {
                let on = CcTarget::Panel(p as u8);
                let fields = PANEL_FIELDS.iter().filter(|f| f.cc.len() == 1 && covered(on, f.cc[0])).map(|f| crate::app::silk(f.name).to_string());
                let pots = panel::TEMPERAMENT.iter().zip(PITCH_CLASS_NAMES).filter(|&(&cc, _)| covered(on, cc)).map(|(_, note)| format!("temperament {note}"));
                names.extend(fields.chain(pots).map(|name| format!("{scope} {name}{KEPT}")));
            }
            let mixer = MIXER_FIELDS.iter().filter(|f| covered(CcTarget::Mixer, f.cc[0]));
            names.extend(mixer.map(|f| format!("{} {}{KEPT}", super::super::SCOPES[3], crate::app::silk(f.name))));
            assert_eq!(marked(&h), names, "{names:?}");
            assert!(names.contains("CENTER CUT OFF FREQ, kept as it is") && names.contains("LEFT ATTACK TIME, kept as it is"), "{names:?}");
            h.snapshot(picture);

            h.hover_at(h.get_by_label("CENTER CUT OFF FREQ, kept as it is").rect().center());
            h.run_steps(40);
            assert!(h.query_by_label("Kept as it is. Your own hand still moves it.").is_some());
            engine.shutdown();
        }

        #[test]
        fn what_the_person_keeps_is_marked_on_the_panel() {
            kept_is_marked(DEFAULT_WINDOW, "workstation_kept");
        }

        #[test]
        fn what_the_person_keeps_is_marked_at_the_smallest_size() {
            kept_is_marked(MIN_WINDOW, "workstation_min_window_kept");
        }

        /// The knob under the pointer turns with the scroll wheel and the arrow keys. Seen failing
        /// with the knob drag-only: the value did not move.
        #[test]
        fn the_wheel_and_arrows_turn_the_knob_under_the_pointer() {
            use ps3300_core::hardware::CcTarget;
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let dir = Dir::new("knob");
            let mut h = window(engine.clone(), &dir);
            h.run_steps(SETTLE);
            let cutoff = ps3300_core::cc::panel::DLPF_CUTOFF;
            let read = || engine.live_patch().get(CcTarget::Panel(0), cutoff);
            let start = read();
            let knob = h.get_by_label("LEFT CUT OFF FREQ").rect().center();
            h.hover_at(knob);
            h.run_steps(2);
            h.key_press(Key::ArrowUp);
            h.run_steps(2);
            assert_eq!(read(), start.saturating_add(8).min(127), "one arrow press, eight steps");
            let before = read();
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: egui::vec2(0.0, -1.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(40);
            assert!(read() < before, "a wheel notch down turned it down: {before} -> {}", read());
            engine.shutdown();
        }
    }
}
