//! The Listening Glass: a live scrolling spectrogram of the audio hub's synth input, with each
//! panel's resonator bands and the harmonic comb of the most recent note drawn over it.
//!
//! The spectrogram is read from the hub's rewind ring on this, the UI thread, through the same
//! lock-free reads every other reader uses (`ps3300_audio::live`). The audio callback never waits
//! for the window. The picture covers the last 6 s, newest at the right.
//!
//! The bands are a model, not a measurement: the input is one mono mix of the three panels, so
//! nothing in the audio says which panel a peak came from. Each band is placed from its knob
//! through the band law measured on this unit (spike d, 2026-12-09), the same law the vowel chart
//! uses, and the window says so. The comb is a model too: the key, the panel's footage and its
//! COARSE, as `measure` reckons the pitch it expects.
//!
//! The window changes nothing.

use std::collections::VecDeque;

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo};
use ps3300_audio::HubInput;
use ps3300_audio::analysis::midi_to_hz;
use ps3300_audio::live::{LiveOptions, LiveSpectrogram, y_of_hz};
use ps3300_core::codec::cc_to_unit;
use ps3300_core::curves;
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::semantic::SemanticPatch;
use ps3300_mcp::measure::sounding_offset;
use ps3300_midi::EngineStatus;

use super::activity::{PANEL_NAMES, note_name};
use super::voices::{AUDIBLE_INTENSITY, Ink, PANEL_COLORS, PanelFormants, hz_label, panel_formants};
use crate::widgets::{KORG_ORANGE, SILK_DIM, SILK_SOFT, SILKSCREEN, VFD_CYAN, WARN_ORANGE};

/// What Stage says when no input of the synth is open.
const NO_SYNTH: &str = "The synth is not plugged into the audio input.";
/// What GLASS shows, for the (i) on its title on Stage.
pub const GLASS_ABOUT: &str = "The sound of the synth over the last seconds: low at the bottom, high at the top, now at the right, brighter \
                               where it is louder. The orange lines are where each panel's three resonators are set to, worked out from \
                               the knobs and not heard. The white lines are the last note played and its overtones. Reads only.";

/// Room left of the plot for the Hz ticks, and right of it for the band numbers.
const TICK_W: f32 = 30.0;
const TAG_W: f32 = 42.0;
/// Room under the plot for the time ticks.
const TIME_H: f32 = 14.0;
pub const MARGINS: f32 = TICK_W + TAG_W;
const HZ_TICKS: [f32; 7] = [100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0];
/// Comb lines drawn: partials 1 to 16, the partials the Phase 1 tuning exit measures. Above
/// that they crowd together on a log axis.
const COMB_MAX: u32 = 16;
/// Band dashes: each panel's dashes sit in its own third of the pattern, so bands of two or
/// three panels at one frequency show every colour in turn instead of the last one drawn.
const BAND_DASH: f32 = 6.0;
/// Least spacing of two band numbers in one column: the 10 point font's line.
const TAG_LINE: f32 = 11.0;
/// How much band history is kept, ms: the 6 s picture and some to spare.
const HISTORY_MS: u64 = 10_000;

/// A note that started, and where it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecentNote {
    pub note: u8,
    /// 0 LEFT, 1 CENTER, 2 RIGHT; `None` for every panel.
    pub panel: Option<u8>,
    /// Wall clock, ms since the Unix epoch.
    pub at_ms: u64,
}

/// Follows the engine status for the most recent note to start: an audition (a key click,
/// audition_chord, a measurement note), a key a trajectory or MIDI file pressed, or a note the
/// synth's own keyboard sent over USB. For a chord it keeps the lowest note.
#[derive(Debug, Default, Clone)]
pub struct NoteWatch {
    held: Vec<(Option<u8>, u8)>,
    pub last: Option<RecentNote>,
}

impl NoteWatch {
    pub fn observe(&mut self, status: &EngineStatus, now: u64) {
        let mut candidates: Vec<RecentNote> = Vec::new();
        let mut held: Vec<(Option<u8>, u8)> = Vec::new();
        if status.trajectory.is_some() {
            held.extend(&status.held_keys);
        }
        if status.midi_playback.is_some() {
            held.extend(&status.playback_notes);
        }
        if let Some(&(panel, note)) = held.iter().filter(|k| !self.held.contains(k)).min_by_key(|k| k.1) {
            candidates.push(RecentNote { note, panel, at_ms: now });
        }
        self.held = held;
        if let Some(a) = &status.audition
            && let Some(&note) = a.notes.iter().min()
        {
            candidates.push(RecentNote { note, panel: a.panel, at_ms: a.started_ms });
        }
        if let Some(k) = status.keyboard_notes_seen.last.as_ref().filter(|k| k.on) {
            // The synth's keyboard plays all three panels.
            candidates.push(RecentNote { note: k.note, panel: None, at_ms: k.received_ms });
        }
        for c in candidates {
            if self.last.is_none_or(|l| c.at_ms > l.at_ms) {
                self.last = Some(c);
            }
        }
    }
}

/// Each panel's resonator bank over time, one entry per change, oldest first.
#[derive(Debug, Default, Clone)]
pub struct BandHistory {
    pub entries: VecDeque<(u64, [PanelFormants; 3])>,
}

impl BandHistory {
    pub fn observe(&mut self, now: u64, bands: [PanelFormants; 3]) {
        if self.entries.back().is_none_or(|(_, b)| *b != bands) {
            self.entries.push_back((now, bands));
        }
        // Keep the newest entry older than the window: it says what the bands were at its left edge.
        while self.entries.len() > 1 && self.entries[1].0 + HISTORY_MS < now {
            self.entries.pop_front();
        }
    }
}

/// The comb's pitch: the key, the panel's footage and its COARSE (for every panel, the one the
/// ear follows), as `measure` expects it.
pub fn comb_f0(note: &RecentNote, live: &HardwarePatch) -> f32 {
    let patch = SemanticPatch::from_hardware(live);
    midi_to_hz(f32::from(note.note) + sounding_offset(&patch, note.panel.map(usize::from)))
}

fn panel_text(panel: Option<u8>) -> &'static str {
    match panel {
        Some(p) => PANEL_NAMES[usize::from(p.min(2))],
        None => "all panels",
    }
}

/// The glass's state between frames: the spectrogram of the current input and its texture.
#[derive(Default)]
pub struct Glass {
    /// The input the spectrogram reads (by address, to notice a replaced input) and the picture.
    spec: Option<(usize, LiveSpectrogram)>,
    texture: Option<TextureHandle>,
    /// The texture is Stage's, in greys.
    grey: bool,
    pub notes: NoteWatch,
    pub bands: BandHistory,
}

impl Glass {
    /// Every frame, open or closed: follow the notes and the resonator knobs.
    pub fn observe(&mut self, status: &EngineStatus, live: &HardwarePatch, now: u64) {
        self.notes.observe(status, now);
        self.bands.observe(now, panel_formants(live));
    }

    /// Bring the picture up to the input's newest audio. A different input, or none, starts over.
    fn follow(&mut self, input: Option<&HubInput>) -> bool {
        let Some(input) = input else {
            self.spec = None;
            self.texture = None;
            return false;
        };
        let key = std::ptr::from_ref(input) as usize;
        if self.spec.as_ref().is_none_or(|(k, s)| *k != key || s.sample_rate() != input.sample_rate) {
            self.spec = Some((key, LiveSpectrogram::new(input.sample_rate, LiveOptions::default())));
            self.texture = None;
        }
        self.spec.as_mut().is_some_and(|(_, s)| s.update(input) > 0)
    }

    /// The text a screen reader (and a test) reads for the plot.
    pub fn summary(&self, input: Option<&HubInput>, live: &HardwarePatch) -> String {
        let Some(input) = input else {
            return "Listening Glass: no synth input in the audio hub".into();
        };
        let seconds = self.spec.as_ref().map_or(LiveOptions::default().seconds, |(_, s)| s.seconds());
        let bands = panel_formants(live);
        let rows: Vec<String> = (0..3)
            .map(|p| format!("{} {}", PANEL_NAMES[p], bands[p].hz.iter().map(|h| format!("{h:.0}")).collect::<Vec<_>>().join("/")))
            .collect();
        let comb = match &self.notes.last {
            Some(n) => format!("comb {} on {}, h1 {:.1} Hz", note_name(n.note), panel_text(n.panel), comb_f0(n, live)),
            None => "no comb: no note played yet".into(),
        };
        format!(
            "Listening Glass: {} channel {}, {} Hz, last {seconds:.0} s. Bands (a model from the knobs, Hz): {}. {comb}",
            input.device,
            input.channel + 1,
            input.sample_rate,
            rows.join("; ")
        )
    }

    /// The same on Stage, in plain words.
    fn plain(&self, input: Option<&HubInput>, live: &HardwarePatch) -> String {
        let Some(input) = input else { return NO_SYNTH.into() };
        let bands = panel_formants(live);
        let [left, center, right] = bands.map(|b| b.hz.map(|h| format!("{h:.0}")).join(", "));
        let note = self.notes.last.as_ref().map_or("no note played yet".into(), |n| format!("the last note {} on {}", note_name(n.note), panel_text(n.panel)));
        format!(
            "The sound of the synth on {}, channel {}. Resonators in Hz: LEFT {left}; CENTER {center}; RIGHT {right}. {note}",
            input.device,
            input.channel + 1
        )
    }

    /// Draw the glass. `plot` is the size of the spectrogram itself. On Stage it has the page's inks:
    /// the sound in greys, every resonator orange with its panel's letter over its number, and the last
    /// note's overtones white.
    pub fn view(&mut self, ui: &mut Ui, input: Option<&HubInput>, live: &HardwarePatch, now: u64, plot: Vec2, ink: Ink) {
        let changed = self.follow(input);
        match input {
            // On Stage the plot itself says that there is none; its place here stays.
            _ if ink.on_stage() => {
                let says = input.map_or(" ".to_string(), |i| {
                    let sounds = i.level_dbfs(0.05) > ps3300_audio::hub::FLOOR_DBFS;
                    format!("{}, channel {}{}", i.device, i.channel + 1, if sounds { "" } else { ", silent" })
                });
                ui.add(egui::Label::new(ink.small(says).color(SILK_SOFT)).truncate());
            }
            Some(i) => {
                let level = i.level_dbfs(0.05);
                let level = if level <= ps3300_audio::hub::FLOOR_DBFS { "silent".to_string() } else { format!("peak {level:.1} dBFS") };
                let caption = format!("{} channel {}, {} Hz, {level}", i.device, i.channel + 1, i.sample_rate);
                ui.add(egui::Label::new(ink.small(caption).color(VFD_CYAN)).truncate());
            }
            None => {
                ui.label(ink.small("No synth input").color(WARN_ORANGE));
            }
        }
        let (outer, resp) = ui.allocate_exact_size(plot + Vec2::new(ink.l(MARGINS), ink.l(TIME_H)), Sense::hover());
        let rect = Rect::from_min_size(outer.min + Vec2::new(ink.l(TICK_W), 0.0), plot);
        let p = ui.painter_at(outer);
        p.rect_filled(rect, 0.0, Color32::BLACK);
        let opts = self.spec.as_ref().map_or(LiveOptions::default(), |(_, s)| s.options());
        let seconds = self.spec.as_ref().map_or(opts.seconds, |(_, s)| s.seconds());
        let y = |hz: f32| y_of_hz(hz, opts.f_min_hz, opts.f_max_hz).map(|v| rect.top() + v * rect.height());
        let x_of = |t_ms: u64| rect.right() - (now.saturating_sub(t_ms) as f32 / 1000.0 / seconds) * rect.width();

        if let Some((_, spec)) = &self.spec {
            if changed || self.texture.is_none() || self.grey != ink.on_stage() {
                self.grey = ink.on_stage();
                let o = spec.options();
                let size = [o.columns as usize, o.rows as usize];
                let image = if self.grey {
                    let grey = |i: usize| (235.0 * spec.level((i % size[0]) as u32, (i / size[0]) as u32)) as u8;
                    egui::ColorImage::from_gray(size, &(0..size[0] * size[1]).map(grey).collect::<Vec<u8>>())
                } else {
                    egui::ColorImage::from_rgb(size, &spec.rgb())
                };
                match &mut self.texture {
                    Some(t) => t.set(image, TextureOptions::LINEAR),
                    None => self.texture = Some(ui.ctx().load_texture("listening-glass", image, TextureOptions::LINEAR)),
                }
            }
            if let Some(t) = &self.texture {
                p.image(t.id(), rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            }
            self.draw_bands(&p, rect, &y, &x_of, ink);
            self.draw_comb(&p, rect, live, &y, &x_of, ink);
            if let Some(why) = input.and_then(HubInput::not_live_reason) {
                p.text(rect.left_top() + Vec2::new(6.0, 4.0), Align2::LEFT_TOP, format!("{why}: the picture holds the last audio it got"), ink.words(11.0), WARN_ORANGE);
            }
        } else if ink.on_stage() {
            // The plot is narrow there, so each text takes the rows it needs.
            let rows = [(12.5, NO_SYNTH), (10.0, "Connect the audio interface: it is picked up by itself. Pick another input in Settings.")].map(|(px, says)| {
                let mut job = egui::text::LayoutJob::simple(says.to_owned(), ink.words(px), SILK_SOFT, rect.width() - ink.l(12.0));
                job.halign = egui::Align::Center;
                p.layout_job(job)
            });
            let gap = ink.l(5.0);
            let mut top = rect.center().y - (rows.iter().map(|g| g.size().y).sum::<f32>() + gap) / 2.0;
            for row in rows {
                let high = row.size().y;
                p.galley(Pos2::new(rect.center().x, top), row, SILK_SOFT);
                top += high + gap;
            }
        } else {
            p.text(rect.center() - Vec2::new(0.0, ink.l(16.0)), Align2::CENTER_CENTER, NO_SYNTH, ink.words(13.0), SILK_SOFT);
            // Two lines, so it fits the plot's 320 point floor.
            for (dy, line) in [(8.0, "Connect the audio interface: it is picked up"), (22.0, "by itself. Pick another input in Settings.")] {
                p.text(rect.center() + Vec2::new(0.0, ink.l(dy)), Align2::CENTER_CENTER, line, ink.font(10.0), SILK_DIM);
            }
        }

        let tick_font = ink.font(9.5);
        let grid = Stroke::new(1.0, Color32::from_white_alpha(28));
        for hz in HZ_TICKS {
            if let Some(yy) = y(hz) {
                p.line_segment([Pos2::new(rect.left() - 3.0, yy), Pos2::new(rect.left(), yy)], Stroke::new(1.0, SILK_DIM));
                // No grid behind the empty state's message.
                if self.spec.is_some() {
                    p.line_segment([Pos2::new(rect.left(), yy), Pos2::new(rect.right(), yy)], grid);
                }
                p.text(Pos2::new(rect.left() - 4.0, yy), Align2::RIGHT_CENTER, hz_label(hz), tick_font.clone(), SILK_DIM);
            }
        }
        let whole = seconds.floor() as u32;
        for s in (0..=whole).step_by(2) {
            let xx = rect.right() - s as f32 / seconds * rect.width();
            let label = if s == 0 { "now".to_string() } else { format!("-{s} s") };
            let anchor = if s == 0 { Align2::RIGHT_TOP } else { Align2::CENTER_TOP };
            p.text(Pos2::new(xx, rect.bottom() + 2.0), anchor, label, tick_font.clone(), SILK_DIM);
        }
        if !ink.on_stage() {
            p.rect_stroke(rect, 0.0, Stroke::new(1.0, VFD_CYAN.gamma_multiply(0.5)), StrokeKind::Outside);
        }
        let summary = if ink.on_stage() { self.plain(input, live) } else { self.summary(input, live) };
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, summary.as_str()));
        resp.on_hover_text(summary.as_str());
        legend(ui, ink);
    }

    /// One line per band and panel, stepping where a knob moved: a dark rail with the panel's
    /// coloured dashes on it. Thin and without the rail below the knob range the law was
    /// measured over; faint while RESONANCE INT is under 0.75.
    fn draw_bands(&self, p: &egui::Painter, rect: Rect, y: &impl Fn(f32) -> Option<f32>, x_of: &impl Fn(u64) -> f32, ink: Ink) {
        let entries: Vec<&(u64, [PanelFormants; 3])> = self.bands.entries.iter().collect();
        for (i, (t, bands)) in entries.iter().enumerate() {
            let x0 = x_of(*t).max(rect.left());
            let x1 = entries.get(i + 1).map_or(rect.right(), |(t1, _)| x_of(*t1).min(rect.right()));
            if x1 <= x0 {
                continue;
            }
            let measured = |b: &PanelFormants, band: usize| f64::from(cc_to_unit(b.cc[band])) >= curves::RESO[band].measured_knobs().0;
            for b in bands.iter() {
                for band in (0..3).filter(|&band| measured(b, band)) {
                    if let Some(yy) = y(b.hz[band]) {
                        p.line_segment([Pos2::new(x0, yy), Pos2::new(x1, yy)], Stroke::new(4.0, Color32::from_black_alpha(200)));
                    }
                }
            }
            for (panel, b) in bands.iter().enumerate() {
                let alpha = if b.intensity >= AUDIBLE_INTENSITY { 1.0 } else { 0.45 };
                for band in 0..3 {
                    let Some(yy) = y(b.hz[band]) else { continue };
                    let width = if measured(b, band) { 2.0 } else { 1.0 };
                    let stroke = Stroke::new(width, ink.color(PANEL_COLORS[panel], KORG_ORANGE).gamma_multiply(alpha));
                    let line = [Pos2::new(x0, yy), Pos2::new(x1, yy)];
                    p.extend(Shape::dashed_line_with_offset(&line, stroke, &[BAND_DASH], &[2.0 * BAND_DASH], panel as f32 * BAND_DASH));
                }
            }
        }
        // The band numbers at the right, one column per panel, so coinciding bands of different
        // panels stay readable; within a column a number too close to the one above moves down.
        if let Some((_, bands)) = self.bands.entries.back() {
            for (panel, b) in bands.iter().enumerate() {
                let mut tags: Vec<(f32, usize)> = (0..3).filter_map(|band| y(b.hz[band]).map(|yy| (yy, band))).collect();
                tags.sort_by(|a, b| a.0.total_cmp(&b.0));
                let x = rect.right() + ink.l(5.0 + panel as f32 * 12.0);
                if ink.on_stage() {
                    p.text(Pos2::new(x, rect.bottom() + 2.0), Align2::LEFT_TOP, &PANEL_NAMES[panel][..1], ink.font(10.0), SILKSCREEN);
                }
                let mut below = f32::MIN;
                for (yy, band) in tags {
                    let yy = yy.max(below + ink.l(TAG_LINE));
                    below = yy;
                    p.text(Pos2::new(x, yy), Align2::LEFT_CENTER, format!("{}", band + 1), ink.font(10.0), ink.color(PANEL_COLORS[panel], KORG_ORANGE));
                }
            }
        }
    }

    /// The most recent note's harmonics, from its onset to now.
    fn draw_comb(&self, p: &egui::Painter, rect: Rect, live: &HardwarePatch, y: &impl Fn(f32) -> Option<f32>, x_of: &impl Fn(u64) -> f32, ink: Ink) {
        let Some(n) = &self.notes.last else { return };
        let f0 = comb_f0(n, live);
        let x0 = x_of(n.at_ms).max(rect.left());
        if x0 >= rect.right() - 2.0 {
            return;
        }
        for k in 1..=COMB_MAX {
            let Some(yy) = y(f0 * k as f32) else { continue };
            let color = Color32::WHITE.gamma_multiply(if k == 1 { 0.95 } else { 0.4 });
            p.extend(Shape::dashed_line(&[Pos2::new(x0, yy), Pos2::new(rect.right(), yy)], Stroke::new(1.0, color), 2.0, 3.0));
        }
        if let Some(yy) = y(f0) {
            let name = format!("{}{}", if ink.on_stage() { "" } else { "h1 " }, note_name(n.note));
            p.text(Pos2::new(x0 + 3.0, yy - 2.0), Align2::LEFT_BOTTOM, name, ink.font(10.0), Color32::WHITE);
        }
    }

    /// What the glass shows and how, for the (i) on its title.
    pub fn about(&self, has_input: bool, live: &HardwarePatch) -> String {
        let mut text = "The synth input's last seconds as a spectrogram, with each panel's resonator bands drawn over it. Reads only.\n\n\
             The bands are a model, not the audio: the input is one mono mix, so each band is placed from its knob through the law \
             measured on 2026-12-09. Thin: knob under 0.3, below the measured range. Faint: RESONANCE INT under 0.75."
            .to_string();
        if has_input {
            let floor = self.spec.as_ref().map_or(LiveOptions::default(), |(_, s)| s.options()).floor_dbfs;
            let comb = match &self.notes.last {
                Some(n) => format!(
                    "White comb: harmonics 1 to 16 of {} on {} from its onset, h1 {:.1} Hz (key, footage and COARSE; FINE and temperament not counted).",
                    note_name(n.note),
                    panel_text(n.panel),
                    comb_f0(n, live)
                ),
                None => "White comb: the harmonics of the next note played.".into(),
            };
            text.push_str(&format!("\n\n{comb} Color: 0 dBFS white to {floor:.0} dBFS black."));
        }
        text
    }
}

/// One row under the plot: each panel's colour and name, and the word "model" for the bands.
/// How the picture is made is in the (i) on the view's title (`Glass::about`).
fn legend(ui: &mut Ui, ink: Ink) {
    ui.horizontal(|ui| {
        if ink.on_stage() {
            for (color, says) in [(KORG_ORANGE, "resonators 1 to 3"), (Color32::WHITE, "the last note")] {
                let (r, _) = ui.allocate_exact_size(Vec2::new(ink.l(14.0), ink.l(10.0)), Sense::hover());
                ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(ink.l(2.0), color));
                ui.label(ink.small(says).color(SILK_SOFT));
            }
            return;
        }
        for (panel, name) in PANEL_NAMES.iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(Vec2::new(ink.l(14.0), ink.l(10.0)), Sense::hover());
            ui.painter().line_segment([r.left_center(), r.right_center()], Stroke::new(ink.l(2.0), PANEL_COLORS[panel]));
            ui.label(ink.small(*name).color(SILK_SOFT));
        }
        ui.label(ink.small("bands: model").color(SILK_DIM));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::cc::panel as pn;
    use ps3300_core::hardware::CcTarget;
    use ps3300_midi::{AuditionStatus, ConnectionStatus, KeyboardNote, TrajectoryProgress, WireLayout};

    const NOW: u64 = 1_000_000;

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

    #[test]
    fn the_newest_note_wins_whichever_source_it_came_from() {
        let mut w = NoteWatch::default();
        let mut st = status();
        w.observe(&st, NOW);
        assert_eq!(w.last, None);
        st.audition = Some(AuditionStatus { notes: vec![64, 57], panel: Some(1), started_ms: NOW - 500, until_ms: NOW + 100 });
        w.observe(&st, NOW);
        assert_eq!(w.last, Some(RecentNote { note: 57, panel: Some(1), at_ms: NOW - 500 }), "the lowest note of the chord");
        // A trajectory presses a key later: it is the newest.
        st.trajectory = Some(TrajectoryProgress { name: "t".into(), progress: 0.1, elapsed_ms: 1, duration_ms: 9, started_ms: NOW });
        st.held_keys = vec![(Some(2), 72)];
        w.observe(&st, NOW + 100);
        assert_eq!(w.last, Some(RecentNote { note: 72, panel: Some(2), at_ms: NOW + 100 }));
        // The same key still held is not a new note; the older audition does not come back.
        w.observe(&st, NOW + 200);
        assert_eq!(w.last.map(|n| n.at_ms), Some(NOW + 100));
        // The synth's keyboard sends a note: all panels.
        st.keyboard_notes_seen.last = Some(KeyboardNote { channel: 1, note: 48, velocity: 64, on: true, received_ms: NOW + 300 });
        w.observe(&st, NOW + 300);
        assert_eq!(w.last, Some(RecentNote { note: 48, panel: None, at_ms: NOW + 300 }));
        // Its note-off is not a note.
        st.keyboard_notes_seen.last = Some(KeyboardNote { channel: 1, note: 50, velocity: 0, on: false, received_ms: NOW + 400 });
        w.observe(&st, NOW + 400);
        assert_eq!(w.last.map(|n| n.note), Some(48));
    }

    #[test]
    fn band_history_records_changes_and_keeps_the_one_at_the_left_edge() {
        let mut h = BandHistory::default();
        let mut hw = HardwarePatch::default();
        h.observe(NOW, panel_formants(&hw));
        h.observe(NOW + 50, panel_formants(&hw));
        assert_eq!(h.entries.len(), 1, "no change, no entry");
        hw.set(CcTarget::Panel(0), pn::RESO_1, 90);
        h.observe(NOW + 1000, panel_formants(&hw));
        assert_eq!(h.entries.len(), 2);
        hw.set(CcTarget::Panel(0), pn::RESO_1, 100);
        h.observe(NOW + 2000 + HISTORY_MS, panel_formants(&hw));
        // The window now starts after NOW + 1000. The NOW entry goes; NOW + 1000 stays, as it
        // says what the bands were at the window's left edge.
        assert_eq!(h.entries.iter().map(|e| e.0).collect::<Vec<_>>(), vec![NOW + 1000, NOW + 2000 + HISTORY_MS]);
    }

    /// A replaced synth input starts a new picture: the old input's columns and sample count
    /// must not carry over, or the glass would show the old audio and wait for the new input to
    /// pass the old one's sample count. No input at all drops the picture.
    #[test]
    fn a_replaced_input_starts_a_new_picture_and_no_input_drops_it() {
        let sr = 8_000;
        let tone = |hz: f32, n: usize| (0..n).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin()).collect::<Vec<f32>>();
        let (a, mut wa) = HubInput::synthetic("first", 0, sr);
        let (b, mut wb) = HubInput::synthetic("second", 0, sr);
        wa.push(&tone(1000.0, 4 * sr as usize));
        wb.push(&tone(300.0, sr as usize));
        let mut g = Glass::default();
        assert!(g.follow(Some(&a)));
        assert!(g.follow(Some(&b)), "the second input draws at once");
        let spec = &g.spec.as_ref().expect("a picture").1;
        let right = spec.options().columns - 1;
        let loud = |hz: f32| spec.level(right, spec.row_of(hz).unwrap());
        assert!(loud(300.0) > 0.5 && loud(1000.0) < 0.2, "300 Hz {} 1 kHz {}", loud(300.0), loud(1000.0));
        assert!(!g.follow(None));
        assert!(g.spec.is_none() && g.texture.is_none());
        assert_eq!(g.summary(None, &HardwarePatch::default()), "Listening Glass: no synth input in the audio hub");
    }

    #[test]
    fn the_comb_starts_at_the_sounding_pitch() {
        let mut hw = HardwarePatch::default();
        let a3 = RecentNote { note: 57, panel: Some(1), at_ms: NOW };
        let patch = SemanticPatch::from_hardware(&hw);
        let want = 440.0 * 2f32.powf((57.0 + sounding_offset(&patch, Some(1)) - 69.0) / 12.0);
        assert!((comb_f0(&a3, &hw) - want).abs() < 0.01);
        // COARSE up 7 semitones moves the comb with it.
        hw.set(CcTarget::Panel(1), pn::SG_COARSE, ps3300_core::codec::unit_to_cc(1.0));
        assert!(comb_f0(&a3, &hw) > want * 1.3, "{}", comb_f0(&a3, &hw));
    }
}
