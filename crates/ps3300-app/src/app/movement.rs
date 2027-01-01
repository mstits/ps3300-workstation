//! The Movement window, opened from Macros: how a sound swells, brightens, bends and is struck over
//! time, one strip a lane. It is changed with the mouse, heard on the sound that is there and kept
//! under a new name. The changes are `ps3300_core::expression`'s ([`Draft`]); the run that plays it is
//! the Stage switch's (`stage_switch::drawn`).
//!
//! How it is heard is no change of it: which parts play, each by the tick at its name, how far they go,
//! how fast and which way ([`Manner`]). A run takes that where it stands. Keep it keeps the lines alone,
//! and a kept performance has both.
//!
//! Nothing here writes over a movement. One that was changed and not kept stands in the window until
//! the app closes, also while another is looked at.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, FontId, Pos2, Rect, Response, RichText, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};
use ps3300_core::expression::{self, BIGGER, Draft, Expression, Lane, SILENT_DB, SMALLER, Store};
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::policy::{falls_after_strikes, falls_short};

use super::stage_switch::{Manner, StageMode};
use super::{Ps3300App, VIEW_ORDER};
use crate::widgets::{SILK_DIM, SILK_SOFT, SILKSCREEN, VFD_BG, VFD_CYAN, WARN_ORANGE};

/// How long a look at the folder of movements stands.
const LOOK: Duration = Duration::from_secs(1);
/// How often the line that shows where it plays is moved.
const PLAYS_LOOK: Duration = Duration::from_millis(33);
/// The room left of the strips, for a lane's name and its buttons, points.
const NAMES_W: f32 = 132.0;
/// How wide the list of movements is, and the most room a new name gets, points.
const LIST_W: f32 = 180.0;
const NAME_W: f32 = 210.0;
/// The room for Keep it beside the name, points.
const KEEP_W: f32 = 64.0;
/// How much of its ink a part that is off keeps.
const DIM: f32 = 0.35;
/// The room at the right of a strip for the numbers of its scale, points.
const SCALE_W: f32 = 36.0;
/// How high the window is but for its strips, points.
const BESIDE_STRIPS: f32 = 196.0;
/// How near the pointer has to be to a line, or to a strike, to have hold of it, points.
const NEAR: f32 = 9.0;
/// How far the mouse goes before it is settled whether it pulls the line or draws it anew, points.
const SETTLED: f32 = 5.0;
/// How far along the strip a hand that did not begin on the line goes before it draws after all, points.
const ASIDE: f32 = 12.0;
/// Values this far apart are shown as points and pulled one by one, points.
const APART: f32 = 8.0;
/// Where they stand closer, how far to either side the line comes along with the hand, points.
const ALONG: f32 = 40.0;
/// The key brightness is worked out on while none is down.
const NO_KEY: u8 = 60;
/// Most characters of a name.
const NAME_MAX: usize = 40;

/// The lanes that are drawn as a line, in the order of the strips.
const LINES: [Lane; 3] = [Lane::Accent, Lane::Brightness, Lane::Pitch];

pub(super) struct Movement {
    pub(super) open: bool,
    /// It was asked for since the last frame, so it comes before the other windows.
    front: bool,
    /// Where the front panel's keys begin: it ends over them, for they play it.
    pub(super) keys_top: f32,
    /// The movement shown.
    name: String,
    /// Every movement opened since the app started, as it stands.
    drafts: Vec<(String, Draft)>,
    names: Vec<String>,
    looked: Option<Instant>,
    /// How far it goes when it is heard, percent.
    depth: u8,
    /// How fast, percent of what is drawn.
    speed: u8,
    backwards: bool,
    /// The parts that are not heard, of any movement that has them.
    off: Vec<Lane>,
    keep_as: String,
    /// What came of the last action, and whether it was refused.
    said: Option<(String, bool)>,
    hand: Option<Hand>,
    short: Short,
    /// In a picture, what the app would say of the run.
    #[cfg(test)]
    shown: Option<Play>,
}

impl Default for Movement {
    fn default() -> Self {
        Self {
            open: false,
            front: false,
            keys_top: 0.0,
            name: String::new(),
            drafts: Vec::new(),
            names: Vec::new(),
            looked: None,
            depth: 100,
            speed: 100,
            backwards: false,
            off: Vec::new(),
            keep_as: String::new(),
            said: None,
            hand: None,
            short: Short::default(),
            #[cfg(test)]
            shown: None,
        }
    }
}

/// What the mouse has hold of, from the press to the release.
#[derive(Debug, Clone)]
enum Hand {
    Line {
        lane: Lane,
        pressed: Pos2,
        /// The line was under the press.
        on_it: bool,
        /// Settled by the first few points it goes: along the strip it draws, up or down it pulls.
        draws: Option<bool>,
        /// Where it has been: times and values.
        path: Vec<(f64, f64)>,
        /// The strip's scale, which holds still under the hand.
        scale: [f64; 2],
    },
    Strike(usize),
}

/// Where the sound on the synth stops short of each line, and what that was worked out from.
#[derive(Default)]
struct Short {
    from: Option<(Expression, u8, HardwarePatch, u8)>,
    lines: [Vec<bool>; 3],
}

impl Short {
    fn follow(&mut self, shape: &Expression, depth: u8, sound: HardwarePatch, key: u8) {
        let same = self.from.as_ref().is_some_and(|(e, d, s, k)| (e, *d, s, *k) == (shape, depth, &sound, key));
        if !same {
            self.lines = LINES.map(|lane| falls_short(shape, lane, f64::from(depth) / 100.0, &sound, key));
            self.from = Some((shape.clone(), depth, sound, key));
        }
    }

    /// Where `lane` stops short: nowhere while it is one of those that are `off`.
    fn of(&self, lane: Lane, off: &[Lane]) -> &[bool] {
        LINES.iter().position(|&l| l == lane && !off.contains(&l)).map_or(&[], |i| &self.lines[i])
    }
}

/// What the app says of the run.
#[derive(Debug, Clone, PartialEq)]
struct Play {
    /// Why it cannot be heard now.
    ready: Result<(), String>,
    on: bool,
    /// Where it stands, s, while it moves.
    at: Option<f64>,
    /// It was played to its end and rests there.
    ended: bool,
    /// Why the last one did not start, or stopped.
    problem: Option<String>,
    /// There is a folder to keep a movement in.
    keeps: bool,
}

/// What the person asked for.
#[derive(Debug, Clone, PartialEq)]
enum Ask {
    Show(String),
    Hear(bool),
    Keep,
}

/// What stands under the pointer, in words, and whether the sound on the synth stops short of it.
type Read = Option<(String, bool)>;

/// One strip: its place, and what its width and height stand for.
#[derive(Debug, Clone, Copy)]
struct Strip {
    rect: Rect,
    seconds: f64,
    scale: [f64; 2],
}

impl Strip {
    /// The part that is drawn on, so that a line at an end of the scale is seen whole and none crosses
    /// the scale's numbers.
    fn inner(&self) -> Rect {
        Rect::from_min_max(self.rect.min + Vec2::new(6.0, 5.0), self.rect.max - Vec2::new(SCALE_W, 5.0))
    }

    fn x(&self, at_s: f64) -> f32 {
        let r = self.inner();
        r.left() + r.width() * (at_s / self.seconds) as f32
    }

    fn y(&self, v: f64) -> f32 {
        let (r, [lo, hi]) = (self.inner(), self.scale);
        r.bottom() - r.height() * ((v.clamp(lo, hi) - lo) / (hi - lo)) as f32
    }

    fn time(&self, x: f32) -> f64 {
        let r = self.inner();
        f64::from((x - r.left()) / r.width()).clamp(0.0, 1.0) * self.seconds
    }

    fn value(&self, y: f32) -> f64 {
        let (r, [lo, hi]) = (self.inner(), self.scale);
        lo + f64::from((r.bottom() - y) / r.height()).clamp(0.0, 1.0) * (hi - lo)
    }

    /// Whether values `frame_s` apart are far enough from each other to be seen one by one.
    fn shows_points(&self, frame_s: f64) -> bool {
        self.x(frame_s) - self.x(0.0) >= APART
    }

    /// How much of such a line comes along to either side with the value that is pulled, s.
    fn reach_s(&self, frame_s: f64) -> f64 {
        if self.shows_points(frame_s) { 0.0 } else { f64::from(ALONG / self.inner().width()) * self.seconds }
    }
}

/// The lowest and highest value a strip shows: all of the line but its silence, with room to draw
/// past it, inside what a movement holds.
fn scale(lane: Lane, line: &[f64]) -> [f64; 2] {
    let heard = |v: &&f64| lane != Lane::Accent || **v > SILENT_DB;
    let [lo, hi] = line.iter().filter(heard).fold([0.0f64; 2], |[lo, hi], &v| [lo.min(v), hi.max(v)]);
    if lane == Lane::Accent {
        return [[-12.0, -24.0, -36.0, -48.0].into_iter().find(|floor| *floor <= lo - 4.0).unwrap_or(SILENT_DB), 0.0];
    }
    let (step, holds) = if lane == Lane::Pitch { (1.0, 24.0) } else { (0.25, 6.0) };
    let room = ((hi - lo) / 4.0).max(step);
    [(((lo - room) / step).floor() * step).max(-holds), (((hi + room) / step).ceil() * step).min(holds)]
}

fn name_of(lane: Lane) -> &'static str {
    match lane {
        Lane::Accent => "Loudness",
        Lane::Brightness => "Brightness",
        Lane::Pitch => "Pitch",
        Lane::Rhythm => "Strikes",
        Lane::Decay => "Dying away",
    }
}

fn unit_of(lane: Lane) -> &'static str {
    match lane {
        Lane::Accent => "dB",
        Lane::Brightness => "octaves",
        Lane::Pitch => "semitones",
        Lane::Rhythm | Lane::Decay => "",
    }
}

/// A lane's value in words, against the sound on the synth as it is, and what is heard of it at `depth`
/// percent where that is not all.
fn in_words(lane: Lane, v: f64, depth: u8) -> String {
    let way = |up: &'static str, down: &'static str| if v > 0.0 { up } else { down };
    // A run takes that part of the dB, octaves and semitones.
    let heard = v.abs() * f64::from(depth) / 100.0;
    let (drawn, heard) = match lane {
        Lane::Accent if v > -0.05 => return "as loud as the sound is".into(),
        Lane::Accent if v <= SILENT_DB => ("silent".to_owned(), format!("{heard:.1} dB softer")),
        Lane::Accent => (format!("{:.1} dB softer than the sound", -v), format!("{heard:.1}")),
        Lane::Brightness if v.abs() < 0.005 => return "as bright as the sound is".into(),
        Lane::Brightness => (format!("{:.2} octaves {} than the sound", v.abs(), way("brighter", "darker")), format!("{heard:.2}")),
        _ if v.abs() < 0.005 => return "on the key".into(),
        _ => (format!("{:.2} semitones {} the key", v.abs(), way("above", "below")), format!("{heard:.2}")),
    };
    if depth < 100 { format!("{drawn} ({heard} at {depth}%)") } else { drawn }
}

/// What says how loud each strike is.
#[derive(Debug, Clone, PartialEq)]
enum Struck {
    /// The loudness line.
    Loudness,
    /// It dies away by itself, in words, at `depth` percent less far. That is a part of its own.
    Falls(String),
}

/// What says how loud each strike of `e` is when `parts` of it are heard. One that dies away is told also
/// where that part is off, for its tick stands beside it.
fn struck(e: &Expression, parts: &[Lane], depth: u8) -> Option<Struck> {
    match falls_after_strikes(e, &[parts, &[Lane::Decay]].concat()) {
        Some(s) if depth == 100 => Some(Struck::Falls(format!("each dies away in {s:.2} s"))),
        Some(s) => Some(Struck::Falls(format!("each falls {:.0} dB in {s:.2} s", -SILENT_DB * f64::from(depth) / 100.0))),
        None => parts.contains(&Lane::Accent).then_some(Struck::Loudness),
    }
}

/// A speed in percent of what is drawn, in words.
fn how_fast(percent: f64) -> String {
    match percent.round() as i64 {
        25 => "quarter speed".into(),
        50 => "half speed".into(),
        100 => "as drawn".into(),
        200 => "double speed".into(),
        other => format!("{other}% speed"),
    }
}

/// `text` with its first letter a capital, and a stop at its end.
fn sentence(text: &str) -> String {
    let mut c = text.chars();
    let first = c.next().map(|f| f.to_ascii_uppercase()).into_iter();
    let end = if text.ends_with('.') { "" } else { "." };
    format!("{}{end}", first.chain(c).collect::<String>())
}

/// A name for what `name` was changed to, that nothing has yet.
fn next_free(name: &str, taken: &[String]) -> String {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
    let stem: String = if stem.is_empty() { name } else { stem }.chars().take(NAME_MAX - 4).collect();
    let free = |n: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    (2..1000).map(|i| format!("{} {i}", stem.trim_end())).find(free).unwrap_or_default()
}

impl Movement {
    /// Read the names there are, once in [`LOOK`].
    fn look(&mut self, store: Option<&Store>, now: Instant) {
        if self.looked.is_none_or(|t| now.saturating_duration_since(t) >= LOOK) {
            self.looked = Some(now);
            self.names = expression::names(store);
        }
        if self.name.is_empty()
            && let Some(first) = self.names.first().cloned()
        {
            self.show(&first, store);
        }
    }

    /// Show `name`: as it stands here if it was changed, else as it is kept. One that cannot be read
    /// leaves the one before.
    fn show(&mut self, name: &str, store: Option<&Store>) {
        if self.draft_of(name).is_none_or(|d| !d.changed()) {
            match expression::find(name, store) {
                Ok(kept) => {
                    self.drafts.retain(|(n, _)| n != name);
                    self.drafts.push((name.to_owned(), Draft::new(kept)));
                }
                Err(why) => {
                    tracing::warn!("the movement {name:?} was not opened: {why}");
                    let kept = self.names.iter().any(|n| n == name);
                    let says = if kept { sentence(&why) } else { format!("There is no movement named {name:?}. Choose one from the list.") };
                    self.said = Some((says, true));
                    return;
                }
            }
        }
        (self.name, self.said, self.hand) = (name.to_owned(), None, None);
        self.keep_as = next_free(name, &self.names);
    }

    fn draft_of(&self, name: &str) -> Option<&Draft> {
        self.drafts.iter().find(|(n, _)| n == name).map(|(_, d)| d)
    }

    fn draft(&self) -> Option<&Draft> {
        self.draft_of(&self.name)
    }

    fn draft_mut(&mut self) -> Option<&mut Draft> {
        self.drafts.iter_mut().find(|(n, _)| *n == self.name).map(|(_, d)| d)
    }

    /// Make a change, and say why where it is refused.
    fn change<T>(&mut self, by: impl FnOnce(&mut Expression) -> Result<T, String>) {
        let Some(draft) = self.draft_mut() else { return };
        self.said = draft.change(by).err().map(|why| {
            tracing::warn!("the movement was not changed: {why}");
            (sentence(&why), true)
        });
    }

    /// The mouse was let go: what it did is one step back.
    fn let_go(&mut self) {
        self.hand = None;
        if let Some(d) = self.draft_mut() {
            d.let_go();
        }
    }

    fn contents(&mut self, ui: &mut Ui, play: &Play, tall: f32) -> Option<Ask> {
        let mut ask = self.top_row(ui, play);
        let Some(draft) = self.draft() else {
            self.said_line(ui, play);
            return ask;
        };
        let now = draft.now().clone();
        let lines: Vec<Lane> = LINES.into_iter().filter(|&l| now.line(l).is_some()).collect();
        // They can all be taken out, and the strip is where the next one goes.
        let struck = !draft.opened().lanes.strikes.is_empty();
        let rows = lines.len() as f32 + if struck { 0.6 } else { 0.0 };
        let high = (tall / rows).clamp(58.0, 112.0);
        let mut read = None;
        for lane in lines {
            read = self.line_strip(ui, lane, &now, high, play.at).or(read);
        }
        if struck {
            read = self.strike_strip(ui, &now, high * 0.6, play.at).or(read);
        }
        axis(ui, now.seconds());
        self.read_line(ui, &now, read);
        ui.separator();
        ask = self.hear_row(ui, play).or(ask);
        self.manner_row(ui);
        self.said_line(ui, play);
        if self.hand.is_some() && !ui.input(|i| i.pointer.any_down()) {
            self.let_go();
        }
        ask
    }

    /// Which movement, the way back of its changes, and what they are kept as.
    fn top_row(&mut self, ui: &mut Ui, play: &Play) -> Option<Ask> {
        let mut ask = None;
        ui.horizontal(|ui| {
            let marked = |m: &Self, n: &str| if m.draft_of(n).is_some_and(Draft::changed) { format!("{n}, changed") } else { n.to_owned() };
            let shown = marked(self, &self.name);
            let r = egui::ComboBox::from_id_salt("movement").width(LIST_W).selected_text(shown).show_ui(ui, |ui| {
                for n in &self.names {
                    if ui.selectable_label(*n == self.name, marked(self, n)).clicked() {
                        ask = Some(Ask::Show(n.clone()));
                    }
                }
            });
            r.response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, "Which movement"));
            if let Some(d) = self.draft() {
                r.response.on_hover_text(sentence(&d.opened().made_from));
            }
            let (back, on) = self.draft().map_or((false, false), |d| (d.can_undo(), d.can_redo()));
            if ui.add_enabled(back, egui::Button::new("Undo edit")).clicked() {
                self.step(Draft::undo);
            }
            if ui.add_enabled(on, egui::Button::new("Redo edit")).clicked() {
                self.step(Draft::redo);
            }
            ask = self.keep_as(ui, play).or(ask.take());
        });
        ask
    }

    fn step(&mut self, by: fn(&mut Draft) -> bool) {
        (self.said, self.hand) = (None, None);
        if let Some(d) = self.draft_mut() {
            by(d);
        }
    }

    /// The tick that says whether `lane` is heard, with `says` beside it.
    fn part(&mut self, ui: &mut Ui, lane: Lane, says: RichText) {
        let mut on = !self.off.contains(&lane);
        ui.spacing_mut().interact_size.y = 14.0;
        let says = says.color(if on { SILKSCREEN } else { SILK_DIM });
        let r = ui.checkbox(&mut on, says);
        if r.on_hover_text("Ticked, this part is heard. Without the tick the sound stays as it is there").clicked() {
            // How each strike dies away moves the volumes too, in the place of Loudness, and its tick only
            // comes into sight here. So it goes and comes back with Loudness, and can then be ticked alone.
            let with = if lane == Lane::Accent { &[Lane::Accent, Lane::Decay][..] } else { &[lane] };
            self.off.retain(|l| !with.contains(l));
            if !on {
                self.off.extend(with);
            }
        }
    }

    /// How it is heard.
    fn manner(&self) -> Manner {
        Manner { depth: f64::from(self.depth) / 100.0, speed: f64::from(self.speed) / 100.0, backwards: self.backwards, off: self.off.clone() }
    }

    /// How much of its ink `lane` has.
    fn ink(&self, lane: Lane) -> f32 {
        if self.off.contains(&lane) { DIM } else { 1.0 }
    }

    /// The name of `lane` and what can be done to the whole of it, and the strip beside them.
    fn line_strip(&mut self, ui: &mut Ui, lane: Lane, e: &Expression, high: f32, at: Option<f64>) -> Read {
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(NAMES_W, high), |ui| {
                ui.set_width(NAMES_W);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(3.0, 2.0);
                    ui.horizontal(|ui| {
                        self.part(ui, lane, RichText::new(name_of(lane)));
                        ui.small(RichText::new(unit_of(lane)).color(SILK_DIM));
                    });
                    if whole(ui, "Smoother", lane, "Take the edge off all of it. Its ends stay where they are") {
                        self.change(|e| e.smooth(lane));
                    }
                    ui.horizontal(|ui| {
                        if whole(ui, "Bigger", lane, "All of it goes half as far again") {
                            self.change(|e| e.scale(lane, BIGGER));
                        }
                        if whole(ui, "Smaller", lane, "The way back from Bigger") {
                            self.change(|e| e.scale(lane, SMALLER));
                        }
                    });
                });
            });
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), high), Sense::drag());
            resp.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, format!("{} over time", name_of(lane))));
            let held = match self.hand {
                Some(Hand::Line { lane: l, scale, .. }) if l == lane => Some(scale),
                _ => None,
            };
            let line = e.line(lane).unwrap_or_default();
            let strip = Strip { rect, seconds: e.seconds(), scale: held.unwrap_or_else(|| scale(lane, line)) };
            self.paint_line(ui, &strip, lane, e, at);
            self.drag_line(ui, &resp, &strip, lane, e);
            let over = match &self.hand {
                // It pulls the line where it was pressed, wherever the hand is by now.
                Some(Hand::Line { lane: l, pressed, draws: Some(false), .. }) if *l == lane => Some(*pressed),
                Some(Hand::Line { lane: l, .. }) if *l == lane => resp.interact_pointer_pos(),
                Some(_) => None,
                None => resp.hover_pos(),
            };
            self.read(ui, &strip, lane, over?.x)
        })
        .inner
    }

    /// A drag up or down pulls the line where it was pressed, and one along the strip draws it anew. The
    /// way the hand goes first settles which. One that did not begin on the line may still turn aside and
    /// draw.
    fn drag_line(&mut self, ui: &Ui, resp: &Response, strip: &Strip, lane: Lane, e: &Expression) {
        let Some(pos) = resp.interact_pointer_pos() else { return };
        let place = |p: Pos2| (strip.time(p.x), drawn_at(lane, strip, p.y));
        if resp.drag_started() {
            let pressed = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
            let under = e.nearest(lane, strip.time(pressed.x)).and_then(|i| e.line(lane)?.get(i));
            let on_it = under.is_some_and(|&v| (strip.y(v) - pressed.y).abs() <= NEAR);
            self.hand = Some(Hand::Line { lane, pressed, on_it, draws: None, path: vec![place(pressed)], scale: strip.scale });
            if let Some(d) = self.draft_mut() {
                d.take_hold();
            }
        }
        let Some(Hand::Line { lane: l, pressed, on_it, draws, path, .. }) = &mut self.hand else { return };
        if *l != lane {
            return;
        }
        let (by, to) = (pos - *pressed, place(pos));
        if path.last() != Some(&to) {
            path.push(to);
        }
        if draws.is_none() && by.length() >= SETTLED {
            *draws = Some(by.x.abs() >= by.y.abs());
        }
        if *draws == Some(false) && !*on_it && by.x.abs() >= ASIDE {
            *draws = Some(true);
        }
        let (draws, path, pulled) = (*draws, path.clone(), e.nearest(lane, strip.time(pressed.x)));
        match (draws, pulled) {
            (Some(true), _) => self.change(|e| e.draw(lane, &path)),
            (Some(false), Some(i)) => self.change(|e| e.pull(lane, i, to.1, strip.reach_s(e.frame_s))),
            _ => {}
        }
        if resp.drag_stopped() {
            self.let_go();
        }
    }

    /// The value of `lane` at `x`: marked on the strip, and in words.
    fn read(&self, ui: &Ui, strip: &Strip, lane: Lane, x: f32) -> Read {
        let e = self.draft()?.now();
        let i = e.nearest(lane, strip.time(x))?;
        let (at, v) = (i as f64 * e.frame_s, e.line(lane)?[i]);
        let short = self.short.of(lane, &self.off).get(i) == Some(&true);
        let p = ui.painter_at(strip.rect);
        p.vline(strip.x(at), strip.rect.y_range(), Stroke::new(1.0, SILK_DIM.gamma_multiply(0.5)));
        p.circle_filled(Pos2::new(strip.x(at), strip.y(v)), 4.0, if short { WARN_ORANGE } else { SILKSCREEN });
        let stops = if short { " This sound cannot go that far." } else { "" };
        let says = if self.off.contains(&lane) { format!("{} (off)", in_words(lane, v, 100)) } else { in_words(lane, v, self.depth) };
        Some((format!("{} at {at:.2} s: {says}.{stops}", name_of(lane)), short))
    }

    fn paint_line(&self, ui: &Ui, strip: &Strip, lane: Lane, e: &Expression, at: Option<f64>) {
        let p = ui.painter_at(strip.rect);
        p.rect_filled(strip.rect, 3.0, VFD_BG);
        let [lo, hi] = strip.scale;
        let inner = strip.inner();
        p.hline(inner.x_range(), strip.y(0.0), Stroke::new(1.0, SILK_DIM.gamma_multiply(0.45)));
        let end = |v: f64| if lane == Lane::Accent && v <= SILENT_DB { "silent".into() } else if v == 0.0 { "0".into() } else { format!("{v:+}") };
        for (y, side, v) in [(inner.top(), Align2::RIGHT_TOP, hi), (inner.bottom(), Align2::RIGHT_BOTTOM, lo)] {
            p.text(Pos2::new(strip.rect.right() - 4.0, y), side, end(v), FontId::proportional(10.0), SILK_DIM);
        }

        let points = |line: &[f64]| -> Vec<Pos2> { line.iter().enumerate().map(|(i, &v)| Pos2::new(strip.x(i as f64 * e.frame_s), strip.y(v))).collect() };
        // As it was opened, behind it.
        if let Some(was) = self.draft().and_then(|d| d.opened().line(lane)).filter(|was| Some(*was) != e.line(lane)) {
            p.add(Shape::line(points(was), Stroke::new(1.0, SILK_DIM.gamma_multiply(0.55))));
        }
        let line = points(e.line(lane).unwrap_or_default());
        let (short, dim) = (self.short.of(lane, &self.off), self.ink(lane));
        let ink = |i: usize| if short.get(i) == Some(&true) { WARN_ORANGE } else { VFD_CYAN.gamma_multiply(dim) };
        // One shape for each stretch of one colour, so that its corners are joined.
        let mut from = 0;
        for i in 1..line.len() {
            if i + 1 == line.len() || ink(i + 1) != ink(from + 1) {
                p.add(Shape::line(line[from..=i].to_vec(), Stroke::new(1.8, ink(from + 1))));
                from = i;
            }
        }
        // Held where it ends, while the rest goes on, and the synth stops as short of it there.
        if let Some(last) = line.last().filter(|last| last.x + 1.0 < strip.x(strip.seconds)) {
            let held = Stroke::new(1.2, ink(line.len() - 1).gamma_multiply(0.6));
            p.add(Shape::dashed_line(&[*last, Pos2::new(strip.x(strip.seconds), last.y)], held, 4.0, 4.0));
        }
        if strip.shows_points(e.frame_s) {
            for (i, q) in line.iter().enumerate() {
                p.circle_filled(*q, 2.5, ink(i));
            }
        }
        plays_at(&p, strip, at.filter(|_| !self.off.contains(&lane)));
    }

    /// The strikes: a click adds one, a drag moves one, a click on one takes it out.
    fn strike_strip(&mut self, ui: &mut Ui, e: &Expression, high: f32, at: Option<f64>) -> Read {
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(NAMES_W, high), |ui| {
                ui.set_width(NAMES_W);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    self.part(ui, Lane::Rhythm, RichText::new(name_of(Lane::Rhythm)));
                    match struck(e, &self.manner().parts(e), self.depth) {
                        Some(Struck::Falls(says)) => self.part(ui, Lane::Decay, RichText::new(says).small()),
                        Some(Struck::Loudness) => _ = ui.small(RichText::new("Loudness sets how loud each is").color(SILK_DIM)),
                        None => {}
                    }
                });
            });
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), high), Sense::click_and_drag());
            resp.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, format!("{} over time", name_of(Lane::Rhythm))));
            let strip = Strip { rect, seconds: e.seconds(), scale: [0.0, 1.0] };
            let under = |x: f32| {
                let away = |t: f64| (strip.x(t) - x).abs();
                let near = e.lanes.strikes.iter().enumerate().min_by(|a, b| away(*a.1).total_cmp(&away(*b.1)))?;
                (away(*near.1) <= NEAR).then_some(near.0)
            };
            if resp.drag_started() {
                let pressed = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
                self.hand = pressed.and_then(|p| under(p.x)).map(Hand::Strike);
                if let (Some(d), true) = (self.draft_mut(), pressed.is_some()) {
                    d.take_hold();
                }
            }
            let held = if let Some(Hand::Strike(i)) = self.hand { Some(i) } else { None };
            if let (Some(i), Some(pos)) = (held, resp.interact_pointer_pos()) {
                self.change(|e| e.move_strike(i, strip.time(pos.x)));
            } else if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                match under(pos.x) {
                    Some(i) => self.change(|e| e.take_out_strike(i)),
                    None => self.change(|e| e.add_strike(strip.time(pos.x))),
                }
            }
            if resp.drag_stopped() {
                self.let_go();
            }
            let over = held.or_else(|| under(resp.hover_pos()?.x));
            let now = self.draft()?.now();
            let p = ui.painter_at(rect);
            p.rect_filled(rect, 3.0, VFD_BG);
            for (i, &t) in now.lanes.strikes.iter().enumerate() {
                let ink = if over == Some(i) { SILKSCREEN } else { VFD_CYAN.gamma_multiply(self.ink(Lane::Rhythm)) };
                let (x, inner) = (strip.x(t), strip.inner());
                p.vline(x, inner.y_range(), Stroke::new(2.0, ink));
                p.circle_filled(Pos2::new(x, inner.top() + 3.0), 4.0, ink);
            }
            plays_at(&p, &strip, at.filter(|_| !self.off.contains(&Lane::Rhythm)));
            let says = match over.and_then(|i| now.lanes.strikes.get(i)) {
                Some(t) => format!("A strike at {t:.2} s. Drag it to move it, click it to take it out."),
                None => format!("{:.2} s. Click to strike it here too.", strip.time(resp.hover_pos()?.x)),
            };
            Some((says, false))
        })
        .inner
    }

    /// What stands under the pointer, or what the mouse does.
    fn read_line(&self, ui: &mut Ui, e: &Expression, read: Read) {
        let short = LINES.iter().any(|&l| self.short.of(l, &self.off).contains(&true));
        let (says, orange) = read.unwrap_or_else(|| {
            if self.manner().parts(e).is_empty() {
                ("No part is ticked, so the sound stays as it is.".into(), false)
            } else if short {
                ("Orange: the sound on the synth cannot go that far, and stops short there.".into(), true)
            } else if e.line(Lane::Accent).is_some() {
                ("Drag a line up or down. Drag along a strip to draw it anew. Under the loudness strip is silence.".into(), false)
            } else {
                ("Drag a line up or down. Drag along a strip to draw it anew.".into(), false)
            }
        });
        ui.label(RichText::new(says).color(if orange { WARN_ORANGE } else { SILK_SOFT }));
    }

    fn hear_row(&mut self, ui: &mut Ui, play: &Play) -> Option<Ask> {
        let mut ask = None;
        ui.horizontal(|ui| {
            if play.on {
                if ui.button("Stop it").on_hover_text("The sound is put back as it was").clicked() {
                    ask = Some(Ask::Hear(false));
                }
            } else if ui.add_enabled(play.ready.is_ok(), egui::Button::new("Hear it")).on_hover_text("Plays the movement on the sound that is on the synth, from the key you hold").clicked() {
                ask = Some(Ask::Hear(true));
            }
            let (says, orange) = match (&play.ready, &play.problem) {
                _ if play.at.is_some() => ("It plays.".into(), false),
                _ if play.on && play.ended => ("It is at its end. Press a key to hear it again.".into(), false),
                _ if play.on => ("Hold a key to hear it. The computer's A S D F play too.".into(), false),
                (Err(why), _) => (why.clone(), true),
                (Ok(()), Some(why)) => (why.clone(), true),
                (Ok(()), None) => (String::new(), false),
            };
            ui.add(egui::Label::new(RichText::new(says).color(if orange { WARN_ORANGE } else { SILK_SOFT })).wrap());
        });
        ask
    }

    /// How it is heard, at rest and while it plays. The speed is last, for its words change their width.
    fn manner_row(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let label = ui.label("Depth");
            ui.add(egui::Slider::new(&mut self.depth, 0..=100).suffix("%")).on_hover_text("0 is the sound as it is, 100 the movement as it is drawn").labelled_by(label.id);
            ui.checkbox(&mut self.backwards, "Backwards").on_hover_text("From its end to its beginning. While it plays it turns round where it stands");
            let label = ui.label("Speed");
            let digits = |typed: &str| typed.trim().trim_end_matches("speed").trim().trim_end_matches('%').trim().parse().ok();
            let speed = egui::Slider::new(&mut self.speed, 25..=200).logarithmic(true).step_by(5.0).custom_formatter(|v, _| how_fast(v)).custom_parser(digits);
            ui.add(speed).on_hover_text("From a quarter of the speed it is drawn at to double. The key keeps its pitch").labelled_by(label.id);
        });
    }

    fn keep_as(&mut self, ui: &mut Ui, play: &Play) -> Option<Ask> {
        let label = ui.label("Keep as");
        let wide = (ui.available_width() - KEEP_W).min(NAME_W);
        ui.add(egui::TextEdit::singleline(&mut self.keep_as).desired_width(wide).char_limit(NAME_MAX)).labelled_by(label.id);
        let named = !self.keep_as.trim().is_empty();
        let tip = "A new movement under this name, as it is drawn. The one it was made from stays as it was";
        ui.add_enabled(play.keeps && named, egui::Button::new("Keep it")).on_hover_text(tip).clicked().then_some(Ask::Keep)
    }

    /// The last action's answer, on a line that is there with or without one, so that nothing jumps. Two
    /// long names are cut there, and hovering shows them whole. A refusal is always whole.
    fn said_line(&self, ui: &mut Ui, play: &Play) {
        let no_folder = (!play.keeps).then(|| ("There is no folder to keep it in.".to_owned(), false));
        let (says, refused) = self.said.clone().or(no_folder).unwrap_or_default();
        let says = RichText::new(if says.is_empty() { " ".into() } else { says }).color(if refused { WARN_ORANGE } else { SILK_SOFT });
        let line = egui::Label::new(says);
        ui.add(if refused { line.wrap() } else { line.truncate() });
    }

    /// Keep what is shown under the name in the box, and show that one.
    fn keep(&mut self, store: Option<&Store>) {
        let name = self.keep_as.trim().to_owned();
        let (Some(draft), Some(store)) = (self.draft(), store) else { return };
        let made = draft.named(&name);
        match store.save_new(&made) {
            Ok(path) => {
                tracing::info!("kept the movement {name:?}, made from {:?}, in {}", self.name, path.display());
                let from = std::mem::take(&mut self.name);
                // What was changed is kept under its own name now, and the first is as it was.
                self.drafts.retain(|(n, _)| *n != from);
                self.names = expression::names(Some(store));
                self.show(&name, Some(store));
                // Which parts, how far, how fast and which way are this window's, and a performance's.
                let drawn = if self.manner() == Manner::default() { "" } else { ", as it is drawn and not as you hear it" };
                self.said.get_or_insert((format!("Kept as {name}{drawn}. {from} is as it was."), false));
            }
            Err(why) => {
                tracing::warn!("the movement was not kept: {why}");
                self.said = Some((sentence(&why), true));
            }
        }
    }
}

/// A button for the whole of `lane`.
fn whole(ui: &mut Ui, word: &str, lane: Lane, tip: &str) -> bool {
    let r = ui.small_button(word);
    r.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{word} {}", name_of(lane).to_lowercase())));
    r.on_hover_text(tip).clicked()
}

/// The value the pointer draws at `y`. Well under the loudness strip is silence, which its scale leaves
/// out.
fn drawn_at(lane: Lane, strip: &Strip, y: f32) -> f64 {
    if lane == Lane::Accent && y > strip.rect.bottom() + NEAR { SILENT_DB } else { strip.value(y) }
}

/// A line through a strip where the movement stands.
fn plays_at(p: &egui::Painter, strip: &Strip, at: Option<f64>) {
    if let Some(at) = at {
        p.vline(strip.x(at.min(strip.seconds)), strip.rect.y_range(), Stroke::new(1.6, SILKSCREEN));
    }
}

/// Seconds along the bottom, under the strips.
fn axis(ui: &mut Ui, seconds: f64) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 13.0), Sense::hover());
    let left = rect.left() + NAMES_W + ui.spacing().item_spacing.x;
    let strip = Strip { rect: Rect::from_min_max(Pos2::new(left, rect.top()), rect.max), seconds, scale: [0.0, 1.0] };
    let wide = f64::from(strip.inner().width()) / seconds;
    let step = [0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0].into_iter().find(|s| s * wide >= 46.0).unwrap_or(20.0);
    let p = ui.painter();
    for i in 0..=(seconds / step + 1e-6) as usize {
        let t = i as f64 * step;
        let x = strip.x(t);
        p.vline(x, rect.top()..=rect.top() + 3.0, Stroke::new(1.0, SILK_DIM));
        // To the hundredth of the smallest step, off the binary dust of the product.
        let t = (t * 100.0).round() / 100.0;
        p.text(Pos2::new(x, rect.bottom()), Align2::CENTER_BOTTOM, if i == 0 { "0 s".into() } else { t.to_string() }, FontId::proportional(10.0), SILK_DIM);
    }
}

impl Ps3300App {
    /// Open the Movement window at the movement `name`, for any page that names one. With none it opens
    /// as it was left.
    pub(super) fn open_movement(&mut self, name: Option<&str>) {
        (self.movement.open, self.movement.front) = (true, true);
        if let Some(name) = name {
            let store = self.movements_kept();
            // The names as they are now, so that the one offered for a copy is free. One that is not among
            // them is refused over the movement shown.
            self.movement.looked = None;
            self.movement.look(store.as_ref(), Instant::now());
            self.movement.show(name, store.as_ref());
        }
    }

    fn movements_kept(&self) -> Option<Store> {
        self.guard_server.as_ref()?.expressions().cloned()
    }

    pub(super) fn movement_window(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let store = self.movements_kept();
        let mut m = std::mem::take(&mut self.movement);
        m.look(store.as_ref(), now);
        self.play_as_drawn(&m);
        let play = self.movement_plays(&m, store.is_some(), now);
        // The key it is played from: the synth's own, or one of this window's.
        let own = self.engine.status().keyboard_notes_seen.held.last().copied();
        let key = own.or(self.stage_switch.keys_on_screen().last().copied()).unwrap_or(NO_KEY);
        if let Some(shape) = m.draft().map(|d| d.now().clone()) {
            m.short.follow(&shape, m.depth, self.engine.patch_under_run(), key);
        }

        let (mut open, mut ask) = (true, None);
        let screen = ctx.content_rect();
        let wide = (screen.width() * 0.55).clamp(600.0, 860.0);
        let corner = screen.right_top() + Vec2::new(-16.0, 90.0);
        let tall = m.keys_top - corner.y - BESIDE_STRIPS;
        let frame = egui::Window::new("Movement").order(VIEW_ORDER).open(&mut open).resizable(false).pivot(Align2::RIGHT_TOP).default_pos(corner);
        let shown = frame.show(ctx, |ui| {
            ui.set_width(wide);
            ask = m.contents(ui, &play, tall);
        });
        if let (true, Some(shown)) = (std::mem::take(&mut m.front), shown) {
            ctx.move_to_top(shown.response.layer_id);
        }
        // At once, so that Hear it plays what is drawn and not what was before.
        self.play_as_drawn(&m);
        match ask {
            Some(Ask::Show(name)) => m.show(&name, store.as_ref()),
            Some(Ask::Keep) => {
                let from = m.name.clone();
                m.keep(store.as_ref());
                if let Some(server) = self.guard_server.as_ref().filter(|_| m.name != from) {
                    server.movement_drawn_from(&m.name, &from);
                }
            }
            Some(Ask::Hear(on)) => self.set_stage_by_hand(if on { StageMode::Movement } else { StageMode::Off }),
            None => {}
        }
        if !open && self.stage_switch.mode() == StageMode::Movement {
            self.set_stage_by_hand(StageMode::Off);
        }
        if !open {
            m.let_go();
        }
        if play.on || play.at.is_some() {
            ctx.request_repaint_after(PLAYS_LOOK);
        }
        m.open = open;
        self.movement = m;
    }

    /// Give the run what is drawn, once the mouse is up.
    fn play_as_drawn(&mut self, m: &Movement) {
        if let Some(d) = m.draft().filter(|_| m.hand.is_none()) {
            self.stage_switch.draw_movement(d.now(), &m.manner());
        }
    }

    fn movement_plays(&mut self, _m: &Movement, keeps: bool, now: Instant) -> Play {
        #[cfg(test)]
        if let Some(shown) = &_m.shown {
            return shown.clone();
        }
        let at = self.stage_switch.movement_at(now);
        let problem = self.stage_switch.problem().filter(|p| p.contains(StageMode::Movement.label()));
        Play {
            ready: self.stage_switch.movement_ready(),
            on: self.stage_switch.mode() == StageMode::Movement,
            at,
            ended: self.stage_switch.movement_ended(),
            problem: problem.map(|p| sentence(p.trim_start_matches("Stage switch: "))),
            keeps,
        }
    }
}

#[cfg(test)]
mod tests;
