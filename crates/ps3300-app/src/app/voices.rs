//! Two read-only views of the voices, each opened from the toolbar.
//!
//! The vowel chart puts the last voice take's F1/F2 path beside the vowel each panel's
//! resonators make. A panel's bands come from its 7-bit knob values through the band laws
//! measured on this unit (spike d, 2026-12-09), so they sit on the grid the synth can reach.
//!
//! The Voice Field shows which keys each panel holds: 49 keys by 3 panels. They are the keys sent to
//! it, from the send log, and those the synth reports held on its own keyboard; who sent a key comes
//! from the engine status. It is a model, not a measurement, and it says so on screen.
//!
//! Neither view changes the sound.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};
use ps3300_core::VoiceTrail;
use ps3300_core::cc::panel as pn;
use ps3300_core::codec::cc_to_unit;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_mcp::voice_map::{reso_hz, reso_step_cents};
use ps3300_midi::EngineStatus;

use super::activity::{KeySource, OwnRuns, PANEL_NAMES, note_name};
use super::front_panel::{KEY_AGENT, KEY_WINDOW};
use super::panel_pen::PANEL;
use crate::widgets::{KORG_ORANGE, LED_GREEN, LED_RED, SILK_DIM, SILK_SOFT, SILKSCREEN, VFD_BG, VFD_CYAN};

/// One colour per panel on the vowel chart: LEFT, CENTER, RIGHT.
pub const PANEL_COLORS: [Color32; 3] = [KORG_ORANGE, LED_GREEN, Color32::from_rgb(190, 140, 255)];

/// The chart's axes, Hz, both drawn in log frequency.
pub const F1_RANGE: (f32, f32) = (150.0, 1500.0);
pub const F2_RANGE: (f32, f32) = (400.0, 4000.0);
const F1_TICKS: [f32; 5] = [200.0, 300.0, 500.0, 700.0, 1000.0];
const F2_TICKS: [f32; 6] = [500.0, 700.0, 1000.0, 1500.0, 2000.0, 3000.0];
/// A panel marker is filled when RESONANCE INT is at least this (+8.8 dB measured at 0.75);
/// below it the bands barely colour the sound and the marker is a ring.
pub const AUDIBLE_INTENSITY: f32 = 0.75;
/// Two trail points further apart than this belong to separate voiced runs; no line joins them.
const TRAIL_GAP_S: f32 = 0.05;

/// Textbook adult male vowel averages (Peterson and Barney 1952), for orientation only:
/// (label, F1, F2).
const LANDMARKS: [(&str, f32, f32); 7] = [
    ("ee", 270.0, 2290.0),
    ("eh", 530.0, 1840.0),
    ("ae", 660.0, 1720.0),
    ("ah", 730.0, 1090.0),
    ("uh", 640.0, 1190.0),
    ("aw", 570.0, 840.0),
    ("oo", 300.0, 870.0),
];

/// One panel's resonator bank as the vowel chart reads it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelFormants {
    /// Peak of RESONATOR 1 to 3, Hz.
    pub hz: [f32; 3],
    /// The knobs' 7-bit values.
    pub cc: [u8; 3],
    /// RESONANCE INT, 0 to 1.
    pub intensity: f32,
}

/// Each panel's resonator peaks from its knob values through the measured band laws.
pub fn panel_formants(live: &HardwarePatch) -> [PanelFormants; 3] {
    std::array::from_fn(|p| {
        let t = CcTarget::Panel(p as u8);
        let cc = [pn::RESO_1, pn::RESO_2, pn::RESO_3].map(|c| live.get(t, c));
        PanelFormants {
            hz: std::array::from_fn(|band| reso_hz(band, cc_to_unit(cc[band]))),
            cc,
            intensity: cc_to_unit(live.get(t, pn::RESO_INT)),
        }
    })
}

/// Lowest and highest key on the Voice Field: the synth's 49 keys, C3 to C7.
pub const FIELD_LOW: u8 = 48;
pub const FIELD_HIGH: u8 = 96;
pub const FIELD_KEYS: usize = (FIELD_HIGH - FIELD_LOW + 1) as usize;

/// Who holds a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    /// It was sent to the synth.
    Sent(KeySource),
    /// It is down on the synth's own keyboard.
    Synth,
}

/// Which keys each panel holds, and from whom.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceField {
    /// Per panel (LEFT, CENTER, RIGHT), per key from `FIELD_LOW`.
    pub cells: [[Option<Holder>; FIELD_KEYS]; 3],
    /// Keys each panel holds that lie outside C3 to C7.
    pub outside: [usize; 3],
}

impl VoiceField {
    /// Keys on panel `p` inside C3 to C7.
    pub fn count(&self, p: usize) -> usize {
        self.cells[p].iter().filter(|c| c.is_some()).count()
    }

    /// What a screen reader (and a test) reads for the field.
    pub fn summary(&self) -> String {
        format!("Voice Field model: {}", self.rows())
    }

    /// Each panel and the keys it holds.
    fn rows(&self) -> String {
        let rows: Vec<String> = (0..3)
            .map(|p| {
                let keys: Vec<String> =
                    self.cells[p].iter().enumerate().filter(|(_, c)| c.is_some()).map(|(i, _)| note_name(FIELD_LOW + i as u8)).collect();
                let mut row = format!("{} {}", PANEL_NAMES[p], if keys.is_empty() { "none".to_string() } else { keys.join(" ") });
                if self.outside[p] > 0 {
                    row.push_str(&format!(" (+{} outside C3 to C7)", self.outside[p]));
                }
                row
            })
            .collect();
        rows.join("; ")
    }
}

/// The keys each panel holds. `held` is what was sent to each and what is down on the synth's own
/// keyboard, a bit a key. The engine status says who sent a key: a trajectory's held keys, a MIDI
/// file's notes and an audition, each on its own panel or on all three. One it does not name, as a
/// mode's own note, is from `others`. The status gives a drone on two panels as one on all three, so
/// it adds no key to what was sent; only with nothing sent, as with no synth on the port, are its
/// keys the ones shown.
pub fn voice_field(status: &EngineStatus, own: &OwnRuns, held: ([u128; 3], [u128; 3]), others: KeySource, now: u64) -> VoiceField {
    let mut from: [[Option<KeySource>; 128]; 3] = [[None; 128]; 3];
    let mut put = |panel: Option<u8>, note: u8, src: KeySource| {
        for (p, keys) in from.iter_mut().enumerate() {
            if panel.is_none_or(|to| usize::from(to.min(2)) == p) {
                keys[usize::from(note & 0x7F)].get_or_insert(src);
            }
        }
    };
    if let Some(t) = &status.trajectory {
        let src = if Some(t.started_ms) == own.trajectory_started_ms { KeySource::Window } else { KeySource::Agent };
        for &(p, n) in &status.held_keys {
            put(p, n, src);
        }
    }
    if status.midi_playback.is_some() {
        for &(p, n) in &status.playback_notes {
            put(p, n, KeySource::Agent);
        }
    }
    if let Some(a) = status.audition.as_ref().filter(|a| now < a.until_ms) {
        let src = if Some(a.started_ms) == own.audition_started_ms { KeySource::Window } else { KeySource::Agent };
        for &n in &a.notes {
            put(a.panel, n, src);
        }
    }
    let (sent, down) = held;
    let on = |keys: u128, k: usize| keys >> k & 1 == 1;
    let any = sent.iter().any(|keys| *keys != 0);
    let mut f = VoiceField { cells: [[None; FIELD_KEYS]; 3], outside: [0; 3] };
    for (p, from) in from.iter().enumerate() {
        for (k, by) in from.iter().enumerate() {
            let sent = if any { on(sent[p], k).then(|| by.unwrap_or(others)) } else { *by };
            let Some(holder) = sent.map(Holder::Sent).or(on(down[p], k).then_some(Holder::Synth)) else { continue };
            match k.checked_sub(usize::from(FIELD_LOW)).and_then(|k| f.cells[p].get_mut(k)) {
                Some(cell) => *cell = Some(holder),
                None => f.outside[p] += 1,
            }
        }
    }
    f
}

/// Keys held on the synth itself.
const KEY_SYNTH: Color32 = Color32::from_rgb(226, 226, 220);

fn holder_color(h: Holder, ink: Ink) -> Color32 {
    match h {
        Holder::Sent(KeySource::Agent) => ink.color(KEY_AGENT, LED_RED),
        Holder::Sent(KeySource::Window) => ink.color(KEY_WINDOW, KORG_ORANGE),
        Holder::Synth => KEY_SYNTH,
    }
}

/// `x` from `lo` to `hi` in log frequency, as 0 to 1 (not clamped).
fn log_pos(hz: f32, (lo, hi): (f32, f32)) -> f32 {
    (hz.max(1.0).ln() - lo.ln()) / (hi.ln() - lo.ln())
}

/// Where (F1, F2) lands in `plot`: F2 rises to the left, F1 downwards, as on a vowel chart.
/// The second value is false when the point lay outside the axes and was held at the edge.
fn chart_pos(plot: Rect, f1: f32, f2: f32) -> (Pos2, bool) {
    let u = 1.0 - log_pos(f2, F2_RANGE);
    let v = log_pos(f1, F1_RANGE);
    let inside = (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
    (Pos2::new(plot.left() + plot.width() * u.clamp(0.0, 1.0), plot.top() + plot.height() * v.clamp(0.0, 1.0)), inside)
}

pub(super) fn hz_label(hz: f32) -> String {
    if hz >= 1000.0 {
        let k = hz / 1000.0;
        if (k - k.round()).abs() < 0.05 { format!("{:.0}k", k) } else { format!("{k:.1}k") }
    } else {
        format!("{hz:.0}")
    }
}

/// The caption over the chart: what the trail is, or why there is none.
pub fn trail_caption(trail: Option<&VoiceTrail>) -> String {
    match trail {
        None => "No voice take yet. Ask a connected assistant to record one.".to_string(),
        Some(t) => match t.formants {
            Some((f1, f2, c)) => format!("{}, {:.1} s: F1 {f1:.0} Hz, F2 {f2:.0} Hz, confidence {c:.2}", t.source, t.duration_s),
            None => format!("{}: no formants. {}", t.source, t.note),
        },
    }
}

/// What the vowel chart shows and how, for the (i) on its title.
pub fn vowel_about() -> String {
    format!(
        "The last voice take's F1/F2 path beside each panel's resonators. Reads only.\n\nThe bands come from each knob through the \
         measured laws: on the 7-bit grid, one step is about {:.0} cents.",
        reso_step_cents(0)
    )
}

/// What the Voice Field shows and how, for the (i) on its title.
pub const FIELD_ABOUT: &str = "A model of the voices, not a measurement: the keys each panel holds, 49 keys by 3 panels. They are \
                               the keys this workstation sent it and the ones held on the synth's own keyboard.";

/// The same for KEYS on Stage.
pub const KEYS_ABOUT: &str = "The keys each panel holds, over the synth's 49. They are the ones sent to it, by a mode, this window, an \
                              assistant or a MIDI file, and the ones held on the synth's own keyboard. A key shows as held even while \
                              its panel is turned down.";

/// How a view is printed: in the normal window, or on Stage's page. There it has the page's letters
/// and ink, and no box of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink {
    /// Stage's letters and lengths against the normal window's.
    by: f32,
    stage: bool,
}

impl Ink {
    pub const WINDOW: Self = Self { by: 1.0, stage: false };

    /// Stage's page at `k` points a unit, the large one or the small one. The least a view prints is
    /// 9.5 points in the window, and here the size of a dial's numerals.
    pub fn stage(k: f32, big: bool) -> Self {
        Self { by: k * if big { 13.0 } else { 12.0 } / 9.5, stage: true }
    }

    pub fn on_stage(self) -> bool {
        self.stage
    }

    /// `v` points of the normal window here.
    pub fn l(self, v: f32) -> f32 {
        v * self.by
    }

    /// Figures and marks, which the normal window prints in its even spaced letters.
    pub fn font(self, px: f32) -> FontId {
        if self.stage { FontId::proportional(px * self.by) } else { FontId::monospace(px) }
    }

    pub fn words(self, px: f32) -> FontId {
        FontId::proportional(px * self.by)
    }

    /// A line under a title or a picture.
    pub fn small(self, text: impl Into<String>) -> RichText {
        let text = RichText::new(text);
        if self.stage { text.font(self.words(10.0)) } else { text.small() }
    }

    /// The normal window's `window`, or Stage's `stage`.
    pub fn color(self, window: Color32, stage: Color32) -> Color32 {
        if self.stage { stage } else { window }
    }
}

/// The voice's way over a chart, brighter toward its end. No line joins two voiced runs.
fn draw_path(p: &egui::Painter, rect: Rect, trail: &VoiceTrail, width: f32, color: Color32) {
    let n = trail.points.len().max(2) as f32;
    for (i, w) in trail.points.windows(2).enumerate() {
        if w[1].0 - w[0].0 > TRAIL_GAP_S {
            continue;
        }
        let age = 0.25 + 0.75 * (i as f32 / n);
        let [a, b] = [w[0], w[1]].map(|(_, f1, f2)| chart_pos(rect, f1, f2).0);
        p.line_segment([a, b], Stroke::new(width, color.gamma_multiply(age)));
    }
    if let Some(&(_, f1, f2)) = trail.points.last() {
        p.circle_filled(chart_pos(rect, f1, f2).0, 2.0 * width, color);
    }
}

/// VOWELS on Stage: the same chart in the page's ink and in plain words. The names of the vowels stand
/// over everything else, each beside its point on the side where no panel's disc is. A disc is a panel's
/// resonators with its letter in it, hollow while they hardly colour the sound.
pub fn mouth_chart(ui: &mut Ui, trail: Option<&VoiceTrail>, panels: &[PanelFormants; 3], plot: Vec2, ink: Ink) {
    let px = 19.0;
    let line = ink.l(20.0);
    let (outer, resp) = ui.allocate_exact_size(plot + Vec2::new(0.0, 2.0 * line), Sense::hover());
    let rect = Rect::from_min_size(outer.min + Vec2::new(0.0, line), plot);
    let p = ui.painter_at(outer);
    p.rect_stroke(rect, 0.0, Stroke::new(1.0, SILK_DIM), StrokeKind::Inside);
    let word = |at: Pos2, align, text: &str| p.text(at, align, text, ink.words(11.0), SILK_SOFT);
    word(Pos2::new(rect.center().x, rect.top() - line * 0.5), Align2::CENTER_CENTER, "MOUTH SHUT");
    let foot = rect.bottom() + line * 0.5;
    word(Pos2::new(rect.left(), foot), Align2::LEFT_CENTER, "TONGUE FRONT");
    word(Pos2::new(rect.center().x, foot), Align2::CENTER_CENTER, "MOUTH OPEN");
    word(Pos2::new(rect.right(), foot), Align2::RIGHT_CENTER, "TONGUE BACK");
    if let Some(t) = trail {
        draw_path(&p, rect, t, ink.l(1.8), LED_RED);
    }
    let r = ink.l(8.0);
    let mut taken: Vec<Rect> = Vec::new();
    for (i, b) in panels.iter().enumerate() {
        let (mut c, inside) = chart_pos(rect.shrink(r + 2.0), b.hz[0], b.hz[1]);
        // Panels set alike stand side by side, each with its own letter to read.
        while taken.iter().any(|other| other.center().distance(c) < 1.6 * r) {
            c.x += 1.7 * r;
        }
        let full = b.intensity >= AUDIBLE_INTENSITY && inside;
        p.circle(c, r, if full { SILKSCREEN } else { PANEL }, Stroke::new(ink.l(1.5), SILKSCREEN));
        p.text(c, Align2::CENTER_CENTER, &PANEL_NAMES[i][..1], ink.words(10.5), if full { PANEL } else { SILKSCREEN });
        taken.push(Rect::from_center_size(c, Vec2::splat(2.0 * r)));
    }
    let points = LANDMARKS.map(|(_, f1, f2)| chart_pos(rect, f1, f2).0);
    for (i, (name, ..)) in LANDMARKS.iter().enumerate() {
        let name = p.layout_no_wrap(name.to_uppercase(), ink.words(px), SILKSCREEN);
        let (at, half) = (points[i], Vec2::new(name.size().x / 2.0 + 2.0, ink.l(px * 0.42)));
        // At the point, or as far off as a disc on it needs: over it, under it, left or right.
        let boxes = [4.0, 12.0, 20.0, 28.0].map(|gap| ink.l(gap)).into_iter().flat_map(|gap| {
            let sides = [Vec2::new(0.0, -half.y - gap), Vec2::new(0.0, half.y + gap), Vec2::new(-half.x - gap, 0.0), Vec2::new(half.x + gap, 0.0)];
            sides.map(|side| Rect::from_center_size(at + side, 2.0 * half))
        });
        let meets = |b: &Rect| taken.iter().filter(|other| other.intersects(*b)).count() + points.iter().filter(|other| b.contains(**other)).count() + usize::from(!rect.contains_rect(*b));
        let place = boxes.min_by_key(meets).unwrap_or(rect);
        if !taken.iter().any(|other| other.contains(at)) {
            p.circle_filled(at, ink.l(1.8), SILKSCREEN);
        }
        // A plate of the page under the letters, so the way does not cross them.
        p.rect_filled(place, 0.0, PANEL);
        p.galley(place.center() - name.size() / 2.0, name, SILKSCREEN);
        taken.push(place);
    }
    let place = |(name, b): (&&str, &PanelFormants)| format!("{name} {:.0} and {:.0} Hz", b.hz[0], b.hz[1]);
    let info = format!("Vowels. {}. Resonators 1 and 2: {}", mouth_caption(trail), PANEL_NAMES.iter().zip(panels).map(place).collect::<Vec<_>>().join("; "));
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, info.as_str()));
    resp.on_hover_text(info.as_str());
    ui.horizontal(|ui| {
        let legend = |ui: &mut Ui, draw: &dyn Fn(&egui::Painter, Pos2), text: &str| {
            let (mark, _) = ui.allocate_exact_size(Vec2::splat(ink.l(10.0)), Sense::hover());
            draw(ui.painter(), mark.center());
            ui.label(ink.small(text).color(SILK_SOFT));
        };
        legend(ui, &|p, c| _ = p.circle_filled(c, ink.l(4.5), LED_RED), &mouth_caption(trail));
        legend(ui, &|p, c| _ = p.circle_filled(c, ink.l(4.5), SILKSCREEN), "each panel's resonators");
    });
}

/// What the red line on Stage's chart is, or why there is none.
fn mouth_caption(trail: Option<&VoiceTrail>) -> String {
    match trail {
        None => "no voice take yet".into(),
        Some(t) if t.formants.is_none() => "no vowel was heard in the last voice take".into(),
        Some(t) => format!("the last voice take, {:.1} s", t.duration_s),
    }
}

/// What VOWELS shows, for the (i) on its title on Stage.
pub const MOUTH_ABOUT: &str = "Where the mouth is for each vowel: shut at the top and open at the bottom, the tongue at the front on the \
                               left and at the back on the right. The red line is the way your last voice take went. Each panel's disc \
                               is the vowel its RESONATORS 1 and 2 are set to, worked out from the knobs; it is hollow while RESONANCE \
                               INT is too low for them to be heard well. Reads only.";

/// Draw the vowel chart: the trail, the landmarks and one marker per panel, then a table of
/// the three banks. `plot` is the size of the plotting area.
pub fn vowel_chart(ui: &mut Ui, trail: Option<&VoiceTrail>, panels: &[PanelFormants; 3], plot: Vec2) {
    let ink = Ink::WINDOW;
    let caption = trail_caption(trail);
    ui.add(egui::Label::new(ink.small(&caption).color(VFD_CYAN)).truncate()).on_hover_text(caption.as_str());
    let tick_w = 30.0;
    let (outer, resp) = ui.allocate_exact_size(plot + Vec2::new(tick_w, 16.0), Sense::hover());
    let rect = Rect::from_min_size(outer.min + Vec2::new(tick_w, 0.0), plot);
    let p = ui.painter_at(outer);
    p.rect_filled(rect, 3.0, VFD_BG);
    let grid = Stroke::new(1.0, Color32::from_gray(38));
    let tick_font = ink.font(9.5);
    for hz in F1_TICKS {
        let y = chart_pos(rect, hz, F2_RANGE.0).0.y;
        p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], grid);
        p.text(Pos2::new(rect.left() - 3.0, y), Align2::RIGHT_CENTER, hz_label(hz), tick_font.clone(), SILK_DIM);
    }
    for hz in F2_TICKS {
        let x = chart_pos(rect, F1_RANGE.0, hz).0.x;
        p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], grid);
        p.text(Pos2::new(x, rect.bottom() + 2.0), Align2::CENTER_TOP, hz_label(hz), tick_font.clone(), SILK_DIM);
    }
    p.text(rect.left_top() + Vec2::new(4.0, 3.0), Align2::LEFT_TOP, "F1 down", ink.words(10.0), SILK_DIM);
    p.text(rect.right_top() + Vec2::new(-4.0, 3.0), Align2::RIGHT_TOP, "F2 left", ink.words(10.0), SILK_DIM);
    for (label, f1, f2) in LANDMARKS {
        p.text(chart_pos(rect, f1, f2).0, Align2::CENTER_CENTER, label, ink.words(11.0), Color32::from_gray(95));
    }
    if let Some(t) = trail {
        draw_path(&p, rect, t, 1.5, VFD_CYAN);
        if let Some((f1, f2, _)) = t.formants {
            let c = chart_pos(rect, f1, f2).0;
            let s = Stroke::new(1.5, SILKSCREEN);
            p.line_segment([c - Vec2::new(6.0, 0.0), c + Vec2::new(6.0, 0.0)], s);
            p.line_segment([c - Vec2::new(0.0, 6.0), c + Vec2::new(0.0, 6.0)], s);
        }
    }
    for (i, b) in panels.iter().enumerate() {
        let (c, inside) = chart_pos(rect, b.hz[0], b.hz[1]);
        let color = PANEL_COLORS[i];
        if b.intensity >= AUDIBLE_INTENSITY && inside {
            p.circle_filled(c, 5.5, color);
        } else {
            p.circle_stroke(c, 5.0, Stroke::new(2.0, color));
        }
        let tag = &PANEL_NAMES[i][..1];
        let right = c.x < rect.right() - 16.0;
        let at = c + Vec2::new(if right { 8.0 } else { -8.0 }, -7.0);
        p.text(at, if right { Align2::LEFT_CENTER } else { Align2::RIGHT_CENTER }, tag, ink.font(11.0), color);
    }
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, VFD_CYAN.gamma_multiply(0.5)), StrokeKind::Inside);
    let info = format!(
        "Vowel chart. {caption}. {}",
        panels
            .iter()
            .enumerate()
            .map(|(i, b)| format!("{} F1 {:.0} F2 {:.0}", PANEL_NAMES[i], b.hz[0], b.hz[1]))
            .collect::<Vec<_>>()
            .join("; ")
    );
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, info.as_str()));
    resp.on_hover_text(
        "Gray letters: textbook adult male vowel averages (Peterson and Barney 1952), for orientation. \
         Cyan: the last take's F1/F2 path, brighter towards its end; the cross is the take's median. \
         Colored dots: each panel's RESONATOR 1 and 2; a ring means RESONANCE INT under 0.75 or a band off the chart.",
    );
    egui::Grid::new("vowel_bands").num_columns(4).spacing(Vec2::new(10.0, 1.0)).show(ui, |ui| {
        for (i, b) in panels.iter().enumerate() {
            let cell = |text: &str, color| RichText::new(text).font(ink.font(11.0)).color(color);
            ui.label(cell(PANEL_NAMES[i], PANEL_COLORS[i]));
            let bands = format!("{} / {} / {} Hz", hz_label(b.hz[0]), hz_label(b.hz[1]), hz_label(b.hz[2]));
            ui.label(cell(&bands, SILKSCREEN));
            ui.label(cell(&format!("INT {:.2}", b.intensity), SILK_SOFT));
            ui.end_row();
        }
    });
    // How the bands are placed is in the (i) on the title (`vowel_about`).
    ui.label(ink.small("bands: model").color(SILK_DIM));
}

/// The Voice Field's columns for the panels' names and their counts, points in the normal window. Stage
/// has no counts, since the panels' lines beside it name the keys, only room for the name C7.
pub fn field_sides(ink: Ink) -> (f32, f32) {
    (52.0, if ink.stage { 8.0 } else { 26.0 })
}

/// Draw the Voice Field: a row of 49 keys per panel, lit by who holds them. `cell` is one
/// key's width in points and `row_h` its height. On Stage it is called KEYS and has the page's inks:
/// orange for this window, white for the synth's keyboard, red for anyone else.
pub fn voice_field_view(ui: &mut Ui, field: &VoiceField, cell: f32, row_h: f32, ink: Ink) {
    let label_w = ink.l(field_sides(ink).0);
    let count_w = ink.l(field_sides(ink).1);
    let gap = ink.l(3.0);
    let width = label_w + cell * FIELD_KEYS as f32 + count_w;
    ui.set_max_width(width);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 3.0 * (row_h + gap) + ink.l(12.0)), Sense::hover());
    let p = ui.painter_at(rect);
    for (row, name) in PANEL_NAMES.iter().enumerate() {
        let top = rect.top() + row as f32 * (row_h + gap);
        p.text(Pos2::new(rect.left(), top + row_h / 2.0), Align2::LEFT_CENTER, *name, ink.font(10.5), SILKSCREEN);
        for k in 0..FIELD_KEYS {
            let note = FIELD_LOW + k as u8;
            let black = matches!(note % 12, 1 | 3 | 6 | 8 | 10);
            let x = rect.left() + label_w + k as f32 * cell;
            let r = Rect::from_min_size(Pos2::new(x, top), Vec2::new(cell - 1.0, row_h));
            let fill = match field.cells[row][k] {
                Some(h) => holder_color(h, ink),
                // Both a step clear of the window's own grey (24), or of the page's (37), so an unlit
                // black key still shows.
                None if black => ink.color(Color32::from_gray(40), Color32::from_gray(22)),
                None => Color32::from_gray(68),
            };
            p.rect_filled(r, 1.0, fill);
            if note.is_multiple_of(12) {
                p.line_segment([Pos2::new(x - 0.5, top - 1.0), Pos2::new(x - 0.5, top + row_h + 1.0)], Stroke::new(1.0, SILK_DIM));
            }
        }
        if !ink.stage {
            let n = field.count(row) + field.outside[row];
            let count = if n == 0 { "-".to_string() } else { n.to_string() };
            p.text(Pos2::new(rect.right(), top + row_h / 2.0), Align2::RIGHT_CENTER, count, ink.font(10.5), SILKSCREEN);
        }
    }
    let label_y = rect.top() + 3.0 * (row_h + gap);
    for c in (FIELD_LOW..=FIELD_HIGH).step_by(12) {
        let x = rect.left() + label_w + f32::from(c - FIELD_LOW) * cell;
        p.text(Pos2::new(x, label_y), Align2::LEFT_TOP, note_name(c), ink.font(9.5), SILK_DIM);
    }
    let summary = if ink.stage { format!("Keys held: {}", field.rows()) } else { field.summary() };
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, summary.as_str()));
    resp.on_hover_text(summary.as_str());
    ui.horizontal(|ui| {
        if !ink.stage {
            ui.label(ink.small("model").color(SILK_DIM));
        }
        // On Stage the row is as narrow as the face's place on the small page.
        let texts = if ink.stage { ["assistant or file", "this window", "the synth"] } else { ["assistant or MIDI file", "this window", "the synth's keyboard"] };
        let holders = [Holder::Sent(KeySource::Agent), Holder::Sent(KeySource::Window), Holder::Synth];
        for (by, text) in holders.into_iter().zip(texts) {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(ink.l(10.0)), Sense::hover());
            ui.painter().rect_filled(r, 1.0, holder_color(by, ink));
            ui.label(ink.small(text).color(SILK_SOFT));
        }
        let outside: usize = field.outside.iter().sum();
        if outside > 0 {
            let says = match ink.stage {
                true => format!("+{outside} beyond"),
                false => format!("+{outside} outside C3 to C7, counted at the right"),
            };
            ui.label(ink.small(says).color(SILK_SOFT));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::{AuditionStatus, ConnectionStatus, TrajectoryProgress, WireLayout};

    const NOW: u64 = 1_000_000;

    #[test]
    fn an_empty_chart_names_no_tool() {
        let says = trail_caption(None);
        assert!(says.starts_with("No voice take yet.") && !says.contains('_'), "{says}");
    }

    fn status() -> EngineStatus {
        EngineStatus {
            connection: ConnectionStatus::Disconnected,
            demo: false,
            midi_enabled: false,
            available_ports: Vec::new(),
            port_override: None,
            trajectory: None,
            midi_playback: None,
            playback_notes: Vec::new(),
            held_notes: Vec::new(),
            held_keys: Vec::new(),
            audition: None,
            messages_sent: 0,
            messages_received: 0,
            device_identity: None,
            capabilities: None,
            layout: WireLayout { global_channel: 0, multi_channel: true },
            mode_detected: true,
            midi_input_open: None,
            mode_probe_error: None,
            last_sysex: None,
            keyboard_notes_seen: Default::default(),
            replay: None,
        }
    }

    fn lit(f: &VoiceField, p: usize) -> Vec<(u8, KeySource)> {
        let sent = |h| if let Holder::Sent(s) = h { s } else { panic!("{h:?} was not sent") };
        f.cells[p].iter().enumerate().filter_map(|(i, c)| c.map(|h| (FIELD_LOW + i as u8, sent(h)))).collect()
    }

    /// The field with nothing sent and no key down on the synth: what the status says.
    fn said(status: &EngineStatus, own: &OwnRuns) -> VoiceField {
        voice_field(status, own, ([0; 3], [0; 3]), KeySource::Window, NOW)
    }

    /// With keys on the wire the field shows those and no others: a mode's own note, the synth's own
    /// keys, and a drone on two panels, which the status has on all three. Seen failing with the
    /// status alone read.
    #[test]
    fn the_field_shows_the_keys_that_are_held() {
        let mut st = status();
        st.trajectory = Some(TrajectoryProgress { name: "line".into(), progress: 0.5, elapsed_ms: 1, duration_ms: 2, started_ms: 7 });
        st.held_keys = vec![(None, 50)];
        let bit = |k: u8| 1u128 << k;
        let f = voice_field(&st, &OwnRuns::default(), ([bit(50) | bit(60), bit(50), 0], [bit(60) | bit(64) | bit(30), 0, 0]), KeySource::Window, NOW);
        let row = |p: usize| -> Vec<(u8, Holder)> { f.cells[p].iter().enumerate().filter_map(|(i, c)| c.map(|h| (FIELD_LOW + i as u8, h))).collect() };
        let agent = (50, Holder::Sent(KeySource::Agent));
        assert_eq!(row(0), [agent, (60, Holder::Sent(KeySource::Window)), (64, Holder::Synth)]);
        assert_eq!((row(1), row(2), f.outside), (vec![agent], vec![], [1, 0, 0]));
    }

    #[test]
    fn a_key_lights_only_the_panel_it_is_sent_to() {
        let mut st = status();
        st.trajectory = Some(TrajectoryProgress { name: "line".into(), progress: 0.5, elapsed_ms: 1, duration_ms: 2, started_ms: 7 });
        st.held_keys = vec![(Some(2), 62), (None, 50), (Some(0), 30)];
        let f = said(&st, &OwnRuns::default());
        assert_eq!(lit(&f, 0), vec![(50, KeySource::Agent)]);
        assert_eq!(lit(&f, 1), vec![(50, KeySource::Agent)]);
        assert_eq!(lit(&f, 2), vec![(50, KeySource::Agent), (62, KeySource::Agent)]);
        assert_eq!(f.outside, [1, 0, 0], "key 30 is below C3");
        let own = OwnRuns { trajectory_started_ms: Some(7), audition_started_ms: None };
        assert_eq!(lit(&said(&st, &own), 2), vec![(50, KeySource::Window), (62, KeySource::Window)]);
        assert_eq!(f.summary(), "Voice Field model: LEFT D3 (+1 outside C3 to C7); CENTER D3; RIGHT D3 D4");
    }

    #[test]
    fn only_running_sources_light_keys() {
        let mut st = status();
        // Stale keys with no trajectory or MIDI file running, and an audition that has ended.
        st.held_keys = vec![(Some(1), 60)];
        st.playback_notes = vec![(Some(0), 64)];
        st.audition = Some(AuditionStatus { notes: vec![72], panel: Some(2), started_ms: NOW - 900, until_ms: NOW - 1 });
        let f = said(&st, &OwnRuns::default());
        assert!((0..3).all(|p| f.count(p) == 0), "{}", f.summary());
        st.midi_playback = Some(TrajectoryProgress { name: "a.mid".into(), progress: 0.1, elapsed_ms: 1, duration_ms: 9, started_ms: 1 });
        st.audition.as_mut().unwrap().until_ms = NOW + 1;
        let f = said(&st, &OwnRuns::default());
        assert_eq!((lit(&f, 0), lit(&f, 1), lit(&f, 2)), (vec![(64, KeySource::Agent)], vec![], vec![(72, KeySource::Agent)]));
    }

    #[test]
    fn panel_bands_follow_each_knob_through_its_own_law() {
        let mut hw = HardwarePatch::default();
        hw.set(CcTarget::Panel(1), pn::RESO_1, 64);
        hw.set(CcTarget::Panel(1), pn::RESO_2, 65);
        hw.set(CcTarget::Panel(1), pn::RESO_3, 127);
        hw.set(CcTarget::Panel(1), pn::RESO_INT, 108);
        let b = panel_formants(&hw)[1];
        assert_eq!(b.cc, [64, 65, 127]);
        // Band 1 at 64/127: 10^(1.797 + 2.212 * 0.504) = 809 Hz, the measured peak at 0.5.
        assert!((b.hz[0] - 809.0).abs() < 15.0, "{:?}", b.hz);
        assert!((b.hz[2] - 10f32.powf(1.820 + 2.175)).abs() < 1.0, "band 3 uses its own law: {:?}", b.hz);
        assert!((b.intensity - 0.85).abs() < 0.01);
    }

    #[test]
    fn the_chart_puts_front_vowels_left_and_open_vowels_low() {
        let plot = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0));
        let (ee, _) = chart_pos(plot, 270.0, 2290.0);
        let (ah, _) = chart_pos(plot, 730.0, 1090.0);
        assert!(ee.x < ah.x && ee.y < ah.y, "{ee:?} {ah:?}");
        let (edge, inside) = chart_pos(plot, 5000.0, 9000.0);
        assert!(!inside && edge == Pos2::new(0.0, 100.0), "{edge:?}");
        assert_eq!(hz_label(1500.0), "1.5k");
        assert_eq!(hz_label(2000.0), "2k");
    }
}
