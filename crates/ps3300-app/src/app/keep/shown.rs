//! What Watch me was shown: for each control from where to where it went and in how long, and a line
//! the player can bend before it is played back. What a path is, `ps3300_core::demonstrate` says. Where
//! the synth sent only the ends the line steps and the words say so, until a hand bends it.

use eframe::egui::{Button, Pos2, RichText, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};
use ps3300_core::codec::{Codec, cc_to_selector};
use ps3300_core::demonstrate::{GRID_MS, Path, Shown};
use ps3300_core::hardware::CcTarget;
use ps3300_core::keep::Pin;
use ps3300_core::semantic::{FieldInfo, MIXER_FIELDS, PANEL_FIELDS};
use ps3300_core::trajectory::TrajectorySpec;

use super::super::front_panel::dial_reading;
use super::super::selector_steps;
use super::plain;
use crate::widgets::{SILK_SOFT, VFD_BG, VFD_CYAN, value_tag};

/// Room for one line, points.
const LINE: Vec2 = Vec2::new(280.0, 48.0);
/// A press takes the line, or a corner of it, from this far away, points.
const NEAR: f32 = 9.0;

/// A movement as it was shown, and as it plays with what the player has bent.
pub(super) struct Watched {
    shown: Shown,
    plays: Shown,
    /// The corner under the pointer: which line, and which of its points.
    held: Option<(usize, usize)>,
    /// What is said of each line. It waits while a corner is held: fewer rows of words would move the
    /// line away under the pointer.
    words: Vec<String>,
}

impl From<Shown> for Watched {
    fn from(shown: Shown) -> Self {
        Self { plays: shown.clone(), shown, held: None, words: Vec::new() }
    }
}

fn field_of(path: &Path) -> Option<&'static FieldInfo> {
    let fields = if path.target == CcTarget::Mixer { MIXER_FIELDS } else { PANEL_FIELDS };
    fields.iter().find(|f| f.cc.contains(&path.cc))
}

/// `value` as the control itself reads: on its dial, or the position of its switch.
fn reads(f: &FieldInfo, value: u8) -> String {
    match f.codec {
        Codec::Switch => if value >= 64 { "on" } else { "off" }.to_owned(),
        Codec::Selector(_) => {
            let steps = selector_steps(f.name);
            steps[usize::from(cc_to_selector(value, steps.len() as u8)).min(steps.len() - 1)].to_owned()
        }
        knob => dial_reading(knob, value),
    }
}

/// From where to where `path` goes and in how long. A turn past both ends is told by how far it went.
fn in_words(path: &Path, bent: bool) -> String {
    let name = plain(&path.name());
    let (Some(f), Some(&first), Some(&last)) = (field_of(path), path.points.first(), path.points.last()) else { return name };
    let (from, to) = (reads(f, first.1), reads(f, last.1));
    if !path.followed && !bent {
        return format!("{name}: {from} to {to}, start and end only. The synth did not send the way between");
    }
    let began = path.points.iter().take_while(|p| p.1 == first.1).last().map_or(0, |p| p.0);
    let seconds = ((last.0 - began) as f64 / 1000.0).max(0.1);
    let (low, high) = (first.1.min(last.1), first.1.max(last.1));
    let values = || path.points.iter().map(|p| p.1);
    let past: Vec<String> = [values().max().filter(|&v| v > high), values().min().filter(|&v| v < low)].into_iter().flatten().map(|v| reads(f, v)).collect();
    let way = if past.is_empty() { String::new() } else { format!(" by way of {}", past.join(" and ")) };
    format!("{name}: {from} to {to}{way} in {seconds:.1} s{}", if bent { ", as you bent it" } else { "" })
}

/// How far `p` is from the line from `a` to `b`.
fn off(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let (along, to) = (b - a, p - a);
    let part = if along.length_sq() > 0.0 { (to.dot(along) / along.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (to - along * part).length()
}

/// The corner that a press at `ms` takes: the one `far` puts nearest where that is near enough or there
/// is no room for another, else a new one on the line there.
fn take(path: &mut Path, ms: u64, far: impl Fn((u64, u8)) -> f32) -> Option<usize> {
    let nearest = (0..path.points.len()).min_by(|&a, &b| far(path.points[a]).total_cmp(&far(path.points[b])))?;
    let after = path.points.partition_point(|p| p.0 <= ms);
    let room = after > 0 && path.points[after - 1].0 + GRID_MS <= ms && path.points.get(after).is_none_or(|p| ms + GRID_MS <= p.0);
    if far(path.points[nearest]) <= NEAR || !room {
        return Some(nearest);
    }
    path.points.insert(after, (ms, path.at(ms).round() as u8));
    Some(after)
}

/// Put corner `i` at `ms` and `value`. It stays between its neighbours, and the first at the start.
fn bend(path: &mut Path, i: usize, ms: u64, value: u8, end: u64) {
    let (from, to) = match i {
        0 => (0, 0),
        _ => (path.points[i - 1].0 + GRID_MS, path.points.get(i + 1).map_or(end, |p| p.0 - GRID_MS)),
    };
    path.points[i] = (ms.clamp(from, to), value.min(127));
}

/// The line of a knob's path over the `span` of the whole movement, in ms, and what a drag does to it.
fn line(ui: &mut Ui, path: &mut Path, f: &FieldInfo, span: u64, held: &mut Option<usize>) {
    let (rect, response) = ui.allocate_exact_size(LINE, Sense::drag());
    let inner = rect.shrink(5.0);
    let at = |(ms, value): (u64, u8)| Pos2::new(inner.left() + inner.width() * ms as f32 / span as f32, inner.bottom() - inner.height() * f32::from(value) / 127.0);
    let under = |p: Pos2| {
        let along = ((p.x - inner.left()) / inner.width()).clamp(0.0, 1.0) * (span / GRID_MS) as f32;
        let up = ((inner.bottom() - p.y) / inner.height()).clamp(0.0, 1.0) * 127.0;
        (along.round() as u64 * GRID_MS, up.round() as u8)
    };
    // It rests at its last value to the end of the movement.
    let drawn = |path: &Path| -> Vec<Pos2> { path.points.iter().copied().chain(path.points.last().map(|p| (span, p.1))).map(at).collect() };
    // A press alone changes nothing.
    if response.dragged()
        && response.drag_delta() != Vec2::ZERO
        && held.is_none()
        && let Some(p) = ui.input(|i| i.pointer.press_origin())
        && drawn(path).windows(2).any(|w| off(p, w[0], w[1]) <= NEAR)
    {
        *held = take(path, under(p).0, |corner| at(corner).distance(p));
    }
    if let (Some(i), Some(p)) = (*held, response.interact_pointer_pos()) {
        let (ms, value) = under(p);
        bend(path, i, ms, value, span);
        value_tag(ui, at(path.points[i]), &format!("{} at {:.1} s", reads(f, path.points[i].1), path.points[i].0 as f64 / 1000.0));
    }
    if !response.dragged() {
        *held = None;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, VFD_BG);
    painter.add(Shape::line(drawn(path), Stroke::new(1.5, VFD_CYAN)));
    for (i, &corner) in path.points.iter().enumerate() {
        let size = if *held == Some(i) { 5.0 } else { 3.0 };
        painter.circle_filled(at(corner), size, VFD_CYAN);
    }
    let name = plain(&path.name());
    response.widget_info(|| WidgetInfo::labeled(Role::GraphicsObject, true, format!("The way of {name}")));
    response.on_hover_text("Drag the line to bend it");
}

impl Watched {
    /// Whether it turns a control that `pin` keeps.
    pub(super) fn turns(&self, pin: &Pin) -> bool {
        self.shown.paths.iter().any(|p| pin.covers(p.target, p.cc))
    }

    /// Draw it. Gives the movement when Play it back is pressed.
    pub(super) fn show(&mut self, ui: &mut Ui) -> Option<TrajectorySpec> {
        if self.shown.paths.is_empty() {
            ui.small("No knob on the synth moved.");
            return None;
        }
        let span = self.shown.ms.max(GRID_MS);
        if self.held.is_none() {
            self.words = self.plays.paths.iter().zip(&self.shown.paths).map(|(plays, shown)| in_words(plays, plays != shown)).collect();
        }
        for (n, path) in self.plays.paths.iter_mut().enumerate() {
            ui.small(self.words[n].as_str());
            // A switch has no way between its positions to bend.
            if let Some(f) = field_of(path).filter(|f| matches!(f.codec, Codec::Unit | Codec::Bipolar(_))) {
                let mut held = self.held.filter(|h| h.0 == n).map(|h| h.1);
                let had = held;
                line(ui, path, f, span, &mut held);
                if held != had {
                    self.held = held.map(|i| (n, i));
                }
            }
        }
        if self.shown.too_long {
            ui.small(RichText::new("Only the first minute is kept.").color(SILK_SOFT));
        }
        let spec = self.plays.trajectory("Your movement");
        ui.horizontal(|ui| {
            let play = ui.add_enabled(spec.is_ok(), Button::new("Play it back")).on_hover_text("Moves the same knobs the same way. Hold a key to hear it").clicked();
            if self.plays != self.shown && ui.button("As you turned it").on_hover_text("Takes back what you bent").clicked() {
                self.plays = self.shown.clone();
            }
            play
        })
        .inner
        .then(|| spec.ok())
        .flatten()
    }
}

#[cfg(test)]
mod tests {
    use ps3300_core::cc::panel;

    use super::*;

    fn path(cc: u8, points: &[(u64, u8)], followed: bool) -> Path {
        Path { target: CcTarget::Panel(1), cc, points: points.to_vec(), followed }
    }

    #[test]
    fn the_words_say_from_where_to_where_and_what_is_not_known() {
        let cutoff = |points, followed| path(panel::DLPF_CUTOFF, points, followed);
        let turned = cutoff(&[(0, 40), (500, 40), (1100, 100)], true);
        assert_eq!(in_words(&turned, false), "CENTER CUT OFF: 3.1 to 7.9 in 0.6 s");
        let back = cutoff(&[(0, 40), (500, 40), (1100, 100), (2300, 70)], true);
        assert_eq!(in_words(&back, false), "CENTER CUT OFF: 3.1 to 5.5 by way of 7.9 in 1.8 s");
        let ends = cutoff(&[(0, 40), (1490, 40), (1500, 110)], false);
        assert_eq!(in_words(&ends, false), "CENTER CUT OFF: 3.1 to 8.7, start and end only. The synth did not send the way between");
        assert_eq!(in_words(&ends, true), "CENTER CUT OFF: 3.1 to 8.7 in 0.1 s, as you bent it");
        // One with its zero in the middle, a switch and a selector read as they do on the panel.
        let balance = path(panel::DLPF_KBD_BALANCE, &[(0, 0), (200, 64)], true);
        assert_eq!(in_words(&balance, false), "CENTER kbd filter balance: -5.0 to +0.0 in 0.2 s");
        assert_eq!(in_words(&path(panel::SG_MOD_ON, &[(0, 0), (190, 0), (200, 127)], false), false).split(", ").next(), Some("CENTER sg mod on: off to on"));
    }

    /// A corner stays in its place in the order whatever the pointer does, on the player's grid.
    #[test]
    fn a_bent_line_still_goes_forward() {
        let mut p = path(panel::DLPF_CUTOFF, &[(0, 40), (1490, 40), (1500, 110)], false);
        // Far from both corners it makes one. Beside them there is no room, and the nearest is taken.
        let far = |at: u64| move |c: (u64, u8)| (c.0.abs_diff(at)) as f32;
        assert_eq!(take(&mut p, 700, far(700)), Some(1));
        assert_eq!(p.points, [(0, 40), (700, 40), (1490, 40), (1500, 110)]);
        assert_eq!(take(&mut p, 1500, |c| 20.0 + f32::from(c.1.abs_diff(100))), Some(3));
        assert_eq!(p.points.len(), 4);
        for (i, ms, value, want) in [(1, 900, 90, (900, 90)), (1, 9000, 200, (1480, 127)), (2, 0, 5, (1490, 5)), (0, 400, 9, (0, 9)), (3, 9000, 60, (2000, 60)), (3, 0, 60, (1500, 60))] {
            bend(&mut p, i, ms, value, 2000);
            assert_eq!(p.points[i], want, "corner {i}");
            assert!(p.points.windows(2).all(|w| w[0].0 + GRID_MS <= w[1].0), "{:?}", p.points);
        }
    }
}
