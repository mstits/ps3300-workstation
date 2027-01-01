//! Stage Mode: the window laid out for performing, as one page. `stage_play` draws it and `stage_view`
//! fills it and does what it asks. Here are the words of some of what it says: which mode runs and for
//! how long, the measured latency with the rest of the numbers in its tooltip, and what the app sees of
//! the synth's own keyboard (`keys_chip`). Here too are the views DISPLAY can put in place of the
//! mode's face: GLASS, VOWELS and KEYS, which show what the normal window's Listening Glass, vowel chart
//! and Voice Field do in the page's own ink and plain words, and the window of VOCODER's voices.
//!
//! Stage plays and changes nothing itself except through PANIC, the page's own controls and its own
//! keyboard. The computer keys do not play here. The toolbar's Stage toggle and Cmd/Ctrl+Shift+F
//! switch it on and off, and Esc still panics.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, RichText, Ui, UiBuilder, Vec2};
use ps3300_audio::looper::LoopState;
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::settings::{SingChords, VocoderCharacter};
use ps3300_core::voice_mix::{Like, MAX_NAME, SavedVoice, VoiceMix};
use ps3300_mcp::policy_tools::{LATENCY_BUDGET_MS, SYNTH_RESPONSE_MS};
use ps3300_mcp::settings_tools::stage_voice::{CYBERPUNK, QUICK_VOICES, matching};
use ps3300_midi::{ControlStatus, EngineStatus, KeyboardNotesSeen, PolicyStatus, ServoStatus};

use super::activity::{KeySource, PANEL_NAMES};
use super::stage_switch::{Blend, START_SENSITIVITY_DB, StageMode};
use super::stage_view::View;
use super::voices::Ink;
use super::{Ps3300App, listen, pick_file, voices};
use crate::widgets::{self, SILK_DIM, SILK_SOFT, SILKSCREEN, VFD_CYAN, WARN_ORANGE};

/// The keyboard shortcut, as the toggle's tooltip names it.
pub const STAGE_KEY: &str = "Cmd/Ctrl+Shift+F";
/// A view's title. This and the lengths under it are the normal window's points, which
/// [`Ink::l`] brings to the page's size.
const TITLE_PX: f32 = 11.7;
/// What the glass draws around its plot: caption, time ticks and the one-row legend.
const GLASS_OVERHEAD: f32 = 52.0;
/// What the vowel chart draws around its plot: a line of words over it and one under it, and its
/// legend.
const VOWEL_OVERHEAD: f32 = 62.0;
/// What the Voice Field draws around its three rows: its title, the notes' names and its legend.
const FIELD_OVERHEAD: f32 = 64.0;
/// How many times its width a Voice Field key is high, at most.
const FIELD_TALL: f32 = 9.0;
/// How soon Stage draws again while nothing on it moves.
const REST: Duration = Duration::from_millis(100);

/// `ms` as `m:ss`, from an hour on as `h:mm:ss`.
fn clock(ms: u64) -> String {
    let (h, m, s) = (ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// How far the running mode is through its length, "0:42 / 2:00"; for one that runs until it is
/// stopped, how long it has run, "0:42".
pub fn elapsed(p: &PolicyStatus, now: u64) -> String {
    let ran = now.saturating_sub(p.started_ms);
    match p.duration_ms {
        Some(d) => format!("{} / {}", clock(ran.min(d)), clock(d)),
        None => clock(ran),
    }
}

/// What the page says under the pointer where it shows [`elapsed`].
pub fn elapsed_tip(p: &PolicyStatus) -> &'static str {
    if p.duration_ms.is_some() { "How long it has run, of the longest it runs" } else { "How long it has run. It runs until you stop it" }
}

/// Both displays read the same completed tick. FINE settings have their own readout.
pub(super) fn spread_cue(s: ps3300_core::policy::LiveSpread) -> String {
    use ps3300_core::policy::SpreadPhase::*;
    match s.phase {
        Waiting => "Spread · hold a steady ah".into(),
        Holding => format!("Hold · {} / 180 ms", s.held_ms),
        Opening => format!("Opening · {:.1} cents each side", s.target_cents),
        Open => format!("Spread · {:.1} cents each side", s.target_cents),
        Brief => "Too short · hold the vowel".into(),
        Pause => "Pause · the spread closes".into(),
        PitchChanged => "Pitch moved · hold steady".into(),
        NewAttack => "New note · hold steady".into(),
        Missing => "Waiting for audio".into(),
        Stale => "Waiting for fresh audio".into(),
        Interrupted => "Gap · hold the vowel again".into(),
    }
}

/// Each switch position and the name of the run it starts, read from the run itself.
static RUN_NAMES: LazyLock<Vec<(StageMode, String)>> =
    LazyLock::new(|| StageMode::ALL.into_iter().filter_map(|m| m.policy(START_SENSITIVITY_DB, SingChords::Steady).map(|p| (m, p.name().to_string()))).collect());

/// The switch position to light: the mode that runs, whoever started it (an agent's run lights
/// its mode though the switch reads Off); the switch's own choice while it is starting or waits for
/// the synth, so that PATCH can be pressed; Off when nothing runs.
pub fn lit_mode(p: Option<&PolicyStatus>, switch: StageMode, starting: bool) -> StageMode {
    match p {
        Some(p) => RUN_NAMES.iter().find(|(_, name)| *name == p.name).map_or(switch, |(m, _)| *m),
        None if starting => switch,
        None => StageMode::Off,
    }
}

/// The beat an agent holds between two panels (hold_beating_drone), in few words, and what more there is
/// to say of it: how sure the reading is, whether it has locked, and how far it is through its hold.
pub fn beat_line(s: &ServoStatus, now: u64) -> (String, String) {
    let name = |p: u8| PANEL_NAMES[usize::from(p.min(2))];
    let pair = format!("{} against {}", name(s.panel), name(s.against));
    let (says, sure) = match (s.beat_hz, s.confidence) {
        (Some(hz), c) => (
            format!("{pair}, {hz:.2} of {:.2} Hz{}", s.target_hz, if s.locked { ", locked" } else { "" }),
            c.map_or(String::new(), |c| format!(", read with confidence {c:.2}")),
        ),
        (None, _) => (format!("{pair}, no beat read yet"), String::new()),
    };
    let state = if s.locked { "locked" } else { "finding its side" };
    let elapsed = now.saturating_sub(s.started_ms).min(s.duration_ms);
    let tip = format!("An assistant holds two panels at {:.2} Hz: {state}{sure}, {} / {}", s.target_hz, clock(elapsed), clock(s.duration_ms));
    (says, tip)
}

/// A header readout (the latency chip, the KEYS readout): its text, what its tooltip says, and
/// its colour.
#[derive(Debug, Clone, PartialEq)]
pub struct Chip {
    pub text: String,
    pub tip: String,
    pub color: Color32,
}

/// What the running mode has learned of the voice, beside the microphone's name.
pub fn learned_line(trim_db: Option<f32>) -> String {
    match trim_db {
        None => "Learning your voice".to_string(),
        Some(0.0) => "Set to your voice".to_string(),
        Some(db) => format!("Set to your voice, {db:+.0} dB"),
    }
}

/// One chip for latency: the measured pipeline median, orange when the voice to synth estimate
/// is at or over the budget. Never green: the mic's input delay and a CC's response were not
/// measured, so an estimate under the budget is not a pass, and under it the chip is cyan.
pub fn latency_chip(p: Option<&PolicyStatus>) -> Chip {
    let ms = |v: f64| format!("{v:.1} ms");
    let Some(p) = p else {
        return Chip { text: "LATENCY -".into(), tip: "Timed while a mode runs.".into(), color: SILK_DIM };
    };
    let estimate = p.estimate_voice_to_synth_ms;
    let color = match (p.pipeline_median_ms, estimate) {
        (None, _) => SILK_DIM,
        (Some(_), Some(e)) if e >= LATENCY_BUDGET_MS => WARN_ORANGE,
        (Some(_), Some(_)) => VFD_CYAN,
        (Some(_), None) => SILK_SOFT,
    };
    let text = format!("LATENCY {}", p.pipeline_median_ms.map_or("-".into(), ms));
    let pipeline = match p.pipeline_median_ms {
        Some(m) => format!(
            "Measured, mic sample to CC sent: median {}, p95 {}, {} CCs timed.",
            ms(m),
            p.pipeline_p95_ms.map_or("-".into(), ms),
            p.latency_samples
        ),
        None => "No CC timed yet.".into(),
    };
    let est = match estimate {
        Some(e) => format!(
            "Voice to synth, estimated: about {}, against a budget of {LATENCY_BUDGET_MS} ms. It adds the slowest rule's analysis lag, \
             the smoothing, the pipeline and the synth's {SYNTH_RESPONSE_MS} ms note-on; the mic's delay and a CC's response are \
             not measured.",
            ms(e)
        ),
        None => format!("Voice to synth: no estimate yet; the budget is {LATENCY_BUDGET_MS} ms."),
    };
    Chip { text, tip: format!("{pipeline}\n{est}"), color }
}

/// The KEYS readout: what the app sees of the synth's own keyboard, read from the count the
/// status tool reports (`EngineStatus::keyboard_notes_seen`), so the two cannot disagree. How
/// many keys are held now; with none held, how long since the last note message; "none yet"
/// before the first. `volumes` are the three panels' mixer volumes in the live patch.
///
/// While the running policy's keys wait for the voice (`PolicyStatus::keys_wait_for_voice`: an
/// agent's own can, no Stage mode does) the tooltip says so in one sentence, and keys held with all
/// three volumes at 0 read as waiting for the voice. The volumes decide that, not the voice gate: a
/// voice over the gate but under a level map's floor leaves the keys silent.
///
/// Nothing is kept between frames. Each frame reads the status and the patch again, so the
/// waiting words end when a key is let go, a panel opens or the mode stops, and the time since
/// the last key counts on the window's clock (`now`): the wall clock, which also stamps
/// `received_ms`.
pub fn keys_chip(seen: &KeyboardNotesSeen, policy: Option<&PolicyStatus>, volumes: [u8; 3], now: u64) -> Chip {
    let waits = policy.is_some_and(|p| p.keys_wait_for_voice);
    let (text, color) = match (seen.held.len(), &seen.last) {
        (0, None) => ("KEYS none yet".to_string(), SILK_DIM),
        (0, Some(last)) => (format!("KEYS last {} ago", clock(now.saturating_sub(last.received_ms))), SILK_SOFT),
        (n, _) if waits && volumes == [0; 3] => (format!("KEYS {n} held, waiting for your voice"), WARN_ORANGE),
        (n, _) => (format!("KEYS {n} held"), VFD_CYAN),
    };
    let mut tip = "Keys held on the synth's own keyboard as the app sees them, or how long since the last one. A press that does \
                   not show here did not reach the app."
        .to_string();
    match policy {
        Some(p) if p.keys_wait_for_voice => {
            let mode = RUN_NAMES.iter().find(|(_, name)| *name == p.name).map_or(p.name.as_str(), |(m, _)| m.label());
            tip.push_str(&format!("\n{mode} sets every panel's volume from your voice: once it has heard you, keys with no voice are silent."));
        }
        Some(_) => {}
        None => tip.push_str("\nNo mode is running: the keys play the patch as it stands."),
    }
    Chip { text, tip, color }
}

/// How an agent took control of the synth and how that ends, only while one has it. The page's header says
/// that an assistant has it; this is on hover there.
pub fn control_tip(control: &ControlStatus) -> Option<String> {
    let l = control.lease.as_ref()?;
    Some(format!(
        "{}. It lapses after {} s idle; PANIC, Esc, undo, a mode, a panel's volume or a key pressed here takes it.",
        if l.explicit { "The assistant asked for control" } else { "The assistant took control with its first call" },
        control.idle_limit_s
    ))
}

/// A view with a title, on the page itself inside `rect`. The (i) beside the title gives `about`, how
/// the view works out what it shows.
fn titled(ui: &mut Ui, rect: Rect, title: &str, about: &str, ink: Ink, add: impl FnOnce(&mut Ui, Vec2)) {
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(ink.words(TITLE_PX)).color(SILKSCREEN));
            widgets::info_mark_by(ui, about, ink.l(1.0), SILKSCREEN);
        });
        let room = ui.available_size() - Vec2::new(0.0, 2.0);
        add(ui, room);
    });
}

// A decision belongs to the saved voice and the live dials the player saw.
// A frame away from Voices, including a change of mode, ends the review.
#[derive(Clone)]
struct VoiceReview {
    replace: bool,
    saved: SavedVoice,
    live: VoiceMix,
    typed: String,
    frame: u64,
}

impl VoiceReview {
    fn id() -> egui::Id {
        egui::Id::unique("stage-voice-review")
    }

    fn current(&self, saved: &[SavedVoice], live: VoiceMix, typed: &str) -> bool {
        self.typed == typed && self.live == live && saved.contains(&self.saved)
    }
}

impl Ps3300App {
    pub(super) fn live_voice_name(&self, mix: VoiceMix) -> Option<(&'static str, &'static str)> {
        matching(mix, self.hub.vocoder_mix()?).map(|v| (v.name, v.cue))
    }

    /// What Vocoder looks after in every frame it is lit, its window open or not: a blend an agent
    /// has moved the voice away from ends, and a WAV dropped on the window or chosen is read.
    pub(super) fn vocoder_upkeep(&mut self, ctx: &egui::Context) {
        let was = self.stage_switch.voice_set();
        if self.stage_switch.blend.as_ref().is_some_and(|b| b.from.blend(b.toward, b.pct) != was) {
            self.stage_switch.blend = None;
        }
        if let Some(path) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            self.stage_switch.read_recording(path, ctx);
        }
        match self.stage_switch.recording_read(ctx) {
            Some(Ok(tone)) => {
                self.stage_switch.blend = None;
                self.stage_switch.set_voice(VoiceMix { like: Some(Like { tone, pct: 100 }), ..was });
            }
            Some(Err(why)) => self.refuse(format!("Recording not used: {why}")),
            None => {}
        }
    }

    /// The voices Vocoder can speak with, in a window of their own while VOICES has it open.
    pub(super) fn voices_window(&mut self, ctx: &egui::Context, spread: Option<ps3300_core::policy::LiveSpread>) {
        if !self.stage_page.voices {
            ctx.data_mut(|d| d.remove::<VoiceReview>(VoiceReview::id()));
            return;
        }
        let mut open = true;
        // Over the figure's foot, clear of PANIC, the modes and the dials.
        let at = ctx.content_rect();
        let corner = egui::pos2(at.left() + at.width() * 0.25, at.top() + at.height() * 0.42);
        let window = egui::Window::new("Voices").order(super::VIEW_ORDER).open(&mut open).resizable(false).default_width(340.0).default_pos(corner);
        let window = if self.hub.voice_blend().is_some() {
            window.max_height((at.height()-120.).clamp(180.,490.)).vscroll(true)
        } else { window };
        window.show(ctx, |ui| self.voice_rows(ui, spread.map(spread_cue).as_deref()));
        self.stage_page.voices = open;
        if !open {
            ctx.data_mut(|d| d.remove::<VoiceReview>(VoiceReview::id()));
        }
    }

    /// The voices kept, one like the voice in a recording, a blend toward another voice, and a name to
    /// keep this one under.
    fn voice_rows(&mut self, ui: &mut Ui, spread: Option<&str>) {
        if self.hub.voice_blend().is_some() {
            self.voice_blend_control(ui);
            ui.separator();
        }
        let was = self.stage_switch.voice_set();
        let saved = self.stage_switch.voices();
        let mut mix = was;
        let ctx = ui.ctx().clone();
        if let Some((control, detail)) = self.hub.vocoder_controls() {
            ui.small("Perform through the synth · changes the live instrument");
            let mut choice = None;
            ui.horizontal_wrapped(|ui| {
                for row in QUICK_VOICES {
                    if ui.button(row.name).on_hover_text(row.cue).clicked() {
                        choice = Some(row);
                    }
                }
                ui.menu_button("Cyberpunk", |ui| {
                    for row in CYBERPUNK {
                        if ui.button(row.name).on_hover_text(row.cue).clicked() {
                            choice = Some(row);
                            ui.close();
                        }
                    }
                });
            });
            if let Some(preset) = choice {
                mix = preset.mix();
                self.stage_switch.blend = None;
                let target = preset.articulation();
                control.set(target.blend);
                control.set_color(target.color);
                detail.store(target.fine_articulation, std::sync::atomic::Ordering::Relaxed);
            }
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut mix.voice_spread, "Voice spread")
                    .on_hover_text("Start together. Hold a steady pitch for 180 ms to move CENTER and RIGHT up to 7 cents each. Turn off for the usual fixed width.");
                if mix.voice_spread {
                    let [l, c, r] = self.engine.sounding_fine_cents();
                    ui.monospace(format!("FINE  C {:+.1}  R {:+.1} ct", c - l, r - l))
                        .on_hover_text("CENTER and RIGHT FINE relative to LEFT, in cents. These are control settings. The actual pitch can drift.");
                } else {
                    ui.small("Hold a vowel to widen");
                }
            });
            if mix.voice_spread {
                ui.label(spread.unwrap_or("Hold a steady ah. Short sounds stay centered."))
                    .on_hover_text("Target per side before smoothing, bends and Push. FINE shows settings. Listen for the actual pitch.");
            } else if let Some((name, cue)) = self.live_voice_name(mix) {
                ui.small(format!("{name} · {cue}"));
            }
            ui.small("Keep as saves the dials and Voice spread. Tone stays with this run.");
        }
        let mut picked_voice = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("KEPT").size(13.0).strong().color(SILK_SOFT));
            if saved.is_empty() {
                ui.label(RichText::new("none yet").size(13.0).color(SILK_DIM));
            }
            for v in &saved {
                picked_voice |= ui.selectable_value(&mut mix, v.mix, RichText::new(&v.name).size(14.0))
                    .on_hover_text("A voice you kept").clicked();
            }
        });
        ui.horizontal(|ui| {
            let (says, ready) = if self.stage_switch.reading_recording() { ("Listening to it", false) } else { ("Like a recording", true) };
            let tip = "Take on the tone of a voice in a WAV file: choose one here, or drop it on the window. It wants 15 s or more of \
                       one person speaking or singing, with no music. Your pitch and timing stay yours";
            if pick_file::HAS_DIALOG && ui.add_enabled(ready, egui::Button::new(says)).on_hover_text(tip).clicked() {
                self.stage_switch.pick_recording(pick_file::wav(&ctx, "Choose a WAV of the voice to sound like"));
            }
            if let Some(like) = &mut mix.like {
                let label = ui.label(RichText::new("RECORDING").size(13.0).strong().color(SILK_SOFT));
                let tip = "How much of the recorded voice's tone the words take on. At 0 the tone is yours";
                ui.add(egui::Slider::new(&mut like.pct, 0..=100)).on_hover_text(tip).labelled_by(label.id);
            }
        });
        if mix != was {
            self.stage_switch.blend = None;
        }
        ui.horizontal(|ui| {
            let mut blend = self.stage_switch.blend.clone();
            let label = ui.label(RichText::new("BLEND WITH").size(13.0).strong().color(SILK_SOFT));
            let shown = blend.as_ref().map_or("None", |b| b.to.as_str()).to_string();
            egui::ComboBox::from_id_salt("blend-with").width(90.0).selected_text(shown).show_ui(ui, |ui| {
                if ui.selectable_label(blend.is_none(), "None").clicked() {
                    blend = None;
                }
                let built_in = VocoderCharacter::ALL.iter().map(|c| (c.label().to_string(), c.mix()));
                for (to, toward) in built_in.chain(saved.iter().map(|v| (v.name.clone(), v.mix))) {
                    let picked = blend.as_ref().is_some_and(|b| b.to == to);
                    if ui.selectable_label(picked, &to).clicked() && !picked {
                        blend = Some(Blend { to, from: mix, toward, pct: 0 });
                    }
                }
            }).response.labelled_by(label.id);
            if let Some(b) = &mut blend {
                ui.spacing_mut().slider_width = 120.0;
                let slider = egui::Slider::new(&mut b.pct, 0..=100).suffix("%");
                if ui.add(slider).on_hover_text("How far toward it: every dial moves together").changed() {
                    mix = b.from.blend(b.toward, b.pct);
                }
            }
            self.stage_switch.blend = blend;
        });
        let id = VoiceReview::id();
        let frame = ctx.cumulative_frame_nr();
        let prior = ctx.data(|d| d.get_temp::<VoiceReview>(id));
        let mut review = prior.filter(|r| {
            !picked_voice && frame.saturating_sub(r.frame) <= 1 && ui.input(|i| i.focused)
                && r.current(&saved, mix, &self.stage_switch.voice_name)
        });
        let mut request = None;
        ui.horizontal(|ui| {
            let name = ui.label(RichText::new("KEEP AS").size(13.0).strong().color(SILK_SOFT));
            let typed = ui
                .add(egui::TextEdit::singleline(&mut self.stage_switch.voice_name).desired_width(110.0).char_limit(MAX_NAME).hint_text("a name"))
                .labelled_by(name.id);
            let enter = typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let name = self.stage_switch.voice_name.trim();
            let ready = review.is_none() && !name.is_empty();
            let keep = ui.add_enabled(ready, egui::Button::new("Keep")).on_hover_text("Keep this voice under the name, beside the others");
            if (keep.clicked() || enter) && ready {
                // Match voice_mix::save, including spaces and non-ASCII case.
                let key = name.to_lowercase();
                if let Some(v) = saved.iter().find(|v| v.name.trim().to_lowercase() == key)
                    && (v.mix != mix || v.name != name || mix != was)
                {
                    request = Some((true, v));
                } else if let Err(why) = self.stage_switch.keep_voice() {
                    self.refuse(format!("Voice not kept: {why}"));
                }
            }
            let says = match (mix.character(), saved.iter().find(|v| v.mix == mix)) {
                (Some(c), _) => c.hint(),
                (None, Some(v)) => {
                    if ui.add_enabled(review.is_none(), egui::Button::new("Forget"))
                        .on_hover_text(format!("Drop {} from the voices kept", v.name)).clicked()
                    {
                        request = Some((false, v));
                    }
                    "A voice you kept"
                }
                (None, None) => "A voice of your own",
            };
            ui.add(egui::Label::new(RichText::new(says).size(13.0).color(SILK_DIM)).truncate());
        });
        if mix != was {
            self.stage_switch.set_voice(mix);
        }
        if let Some((replace, target)) = request {
            review = Some(VoiceReview {
                replace, saved: target.clone(), live: mix, typed: self.stage_switch.voice_name.clone(), frame,
            });
        }
        if let Some(mut r) = review
            && r.typed == self.stage_switch.voice_name
        {
            ui.separator();
            let name = &r.saved.name;
            let (message, action) = if r.replace {
                (format!("Replace “{name}” with the current voice? The saved settings will be lost."), "Replace Voice")
            } else {
                (format!("Permanently delete “{name}” from saved voices? Your live settings stay the same."), "Delete Voice")
            };
            ui.add(egui::Label::new(message).wrap());
            let response = ui.horizontal(|ui| {
                let cancel = ui.button("Cancel").clicked();
                let confirm = ui.button(action).clicked();
                (cancel, confirm)
            });
            if request.is_some() {
                response.response.scroll_to_me(None);
            }
            let (cancel, confirm) = response.inner;
            if !cancel && !confirm {
                r.frame = frame;
                ctx.data_mut(|d| d.insert_temp(id, r));
                return;
            }
            if confirm && !cancel && request.is_none() {
                if !r.current(&self.stage_switch.voices(), self.stage_switch.voice_set(), &self.stage_switch.voice_name) {
                    self.refuse("The voice changed. Review it again before saving or deleting.");
                } else if r.replace {
                    if let Err(why) = self.stage_switch.keep_voice() {
                        self.refuse(format!("Voice not kept: {why}"));
                    }
                } else {
                    self.stage_switch.forget_voice(name);
                }
            }
        }
        ctx.data_mut(|d| d.remove::<VoiceReview>(id));
    }

    /// SENSITIVITY moved to `db`. A running mode that cannot take it (it has just
    /// stopped) is a refusal: it stands in red until dismissed or the next action goes through.
    pub(super) fn move_sensitivity(&mut self, db: f32) {
        if let Some(e) = self.stage_switch.set_sensitivity(db) {
            self.refuse(format!("Sensitivity not applied: {e}"));
        }
    }

    /// How soon Stage draws again. The glass scrolls, so it has the full rate. The rest has it only
    /// while something the page shows moves: a figure, a dial, a volume, a key or HEARD, a note's bars
    /// as they pulse, the loop's bar. A mode that runs and hears nothing moves nothing. At rest a
    /// tenth of a second still lights a key at once, and is as fine as the loop's seconds are printed.
    /// A take has the full rate, since each frame looks at the tenth of a second before it for a level
    /// over full scale.
    pub(super) fn stage_frame(&self, status: &EngineStatus) -> Duration {
        let view = self.stage_page.view();
        let moves = (view == View::Rings && self.rings.moving)
            || view == View::Glass
            || self.stage_page.live.moves(Instant::now())
            || status.trajectory.is_some()
            || status.midi_playback.is_some()
            || status.replay.is_some()
            || self.recorder.going().is_some()
            || self.recorder.busy()
            || (view == View::Loop && !matches!(self.loop_status().state, LoopState::Empty | LoopState::Stopped));
        if moves { super::FRAME } else { REST }
    }

    /// The Listening Glass, filling `rect`.
    pub(super) fn glass_view(&mut self, ui: &mut Ui, rect: Rect, live: &HardwarePatch, now: u64, ink: Ink) {
        let input = self.hub.input(ps3300_audio::Role::Synth);
        let glass = &mut self.glass;
        titled(ui, rect, "GLASS", listen::GLASS_ABOUT, ink, |ui, room| {
            let plot = Vec2::new(room.x - ink.l(listen::MARGINS), room.y - ink.l(GLASS_OVERHEAD)).max(Vec2::new(120.0, 60.0));
            glass.view(ui, input.as_deref(), live, now, plot, ink);
        });
    }

    /// The vowel chart, as large as `rect` lets it be.
    pub(super) fn vowels_view(&self, ui: &mut Ui, rect: Rect, live: &HardwarePatch, ink: Ink) {
        let trail = self.engine.read(|s| s.voice_trail.clone());
        let bands = voices::panel_formants(live);
        titled(ui, rect, "VOWELS", voices::MOUTH_ABOUT, ink, |ui, room| {
            let h = (room.y - ink.l(VOWEL_OVERHEAD)).min(room.x).max(60.0);
            voices::mouth_chart(ui, trail.as_deref(), &bands, Vec2::new(room.x, h), ink);
        });
    }

    /// Who sends the keys the engine status says nothing of, a mode's among them: whoever started the
    /// mode that runs, or with none whoever has control.
    pub(super) fn others_keys(&self) -> KeySource {
        let agents = match self.engine.policy_status() {
            Some(p) => !p.from_window,
            None => self.engine.control_status().lease.is_some(),
        };
        if agents { KeySource::Agent } else { KeySource::Window }
    }

    /// The Voice Field across `rect`, its rows as high as it has room for up to [`FIELD_TALL`] keys'
    /// widths, and in the middle of it.
    pub(super) fn keys_view(&self, ui: &mut Ui, rect: Rect, status: &EngineStatus, held: ([u128; 3], [u128; 3]), now: u64, ink: Ink) {
        let field = voices::voice_field(status, &self.own, held, self.others_keys(), now);
        let (names, counts) = voices::field_sides(ink);
        let cell = (rect.width() - ink.l(names + counts)) / voices::FIELD_KEYS as f32;
        let row_h = ((rect.height() - ink.l(FIELD_OVERHEAD)) / 3.0).min(cell * FIELD_TALL);
        let rect = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 3.0 * row_h + ink.l(FIELD_OVERHEAD)));
        titled(ui, rect, "KEYS", voices::KEYS_ABOUT, ink, |ui, _| voices::voice_field_view(ui, &field, cell, row_h, ink));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use ps3300_midi::{KeyboardNote, LeaseStatus};

    fn running() -> PolicyStatus {
        PolicyStatus {
            guard_job: None,
            name: "talkbox".into(),
            started_ms: 1_000,
            duration_ms: Some(120_000),
            pipeline_median_ms: Some(9.64),
            pipeline_p95_ms: Some(14.0),
            latency_samples: 412,
            estimate_voice_to_synth_ms: Some(41.06),
            ccs_sent: 500,
            from_window: false,
            echo: None,
            sing_key_found: None,
            sing_beat: None,
            voice_trim_db: None,
            voice_over_gate_db: None,
            voice_spread: None,
            keys_wait_for_voice: true,
            panels_off: None,
            phrase: None,
        }
    }

    #[test]
    fn the_header_reads_the_running_mode_and_its_latency() {
        let p = running();
        assert_eq!(elapsed(&p, 43_500), "0:42 / 2:00");
        assert_eq!(elapsed(&p, 999_999), "2:00 / 2:00", "never past its length");
        // A mode started in the window has no length, and hours in it reads them.
        let window = PolicyStatus { duration_ms: None, ..running() };
        assert_eq!(elapsed(&window, 43_500), "0:42");
        assert_eq!(elapsed(&window, 1_000 + 2 * 3_600_000 + 5 * 60_000 + 9_000), "2:05:09");
        let chip = latency_chip(Some(&p));
        assert_eq!(chip.text, "LATENCY 9.6 ms");
        assert_eq!(chip.color, WARN_ORANGE, "the estimate is over the 40 ms budget");
        for part in ["median 9.6 ms, p95 14.0 ms, 412 CCs timed", "about 41.1 ms, against a budget of 40 ms", "8.2 ms note-on", "not measured"] {
            assert!(chip.tip.contains(part), "{part}: {}", chip.tip);
        }
        // Under the budget the estimate is still not a pass: what it leaves out was never measured.
        let under = PolicyStatus { estimate_voice_to_synth_ms: Some(33.4), ..running() };
        let chip = latency_chip(Some(&under));
        assert_ne!(chip.color, crate::widgets::LED_GREEN, "an estimate under the budget does not read as a pass");
        assert_eq!(chip.color, VFD_CYAN);
        assert_eq!(latency_chip(None).text, "LATENCY -");
        let free = ControlStatus { lease: None, idle_limit_s: 120, last_window_takeover: None };
        assert_eq!(control_tip(&free), None, "nothing said while no agent has control");
        let held = ControlStatus {
            lease: Some(LeaseStatus { holder: "MCP session 3 (agent)".into(), holder_id: 3, explicit: true, held_s: 5, idle_s: 1, lapses_in_s: 119 }),
            ..free
        };
        let tip = control_tip(&held).unwrap();
        assert!(tip.contains("lapses after 120 s idle"), "{tip}");
        // How it was taken, and no name of who. Seen failing with the older "It asked" and "It took".
        assert!(tip.starts_with("The assistant asked for control. ") && !tip.contains("session"), "{tip}");
        let first_call = ControlStatus { lease: held.lease.clone().map(|l| LeaseStatus { explicit: false, ..l }), ..held };
        let tip = control_tip(&first_call).unwrap();
        assert!(tip.starts_with("The assistant took control with its first call. "), "{tip}");
        // Leaving Stage, the views and the computer's keys take nothing.
        assert!(tip.ends_with("PANIC, Esc, undo, a mode, a panel's volume or a key pressed here takes it.") && !tip.contains("any click"), "{tip}");
    }

    /// What the synth's keyboard has sent: `held` down now, the last note message at `last_ms`.
    fn seen(held: &[u8], last_ms: Option<u64>) -> KeyboardNotesSeen {
        let last = last_ms.map(|received_ms| KeyboardNote { channel: 1, note: 60, velocity: 64, on: !held.is_empty(), received_ms });
        KeyboardNotesSeen { held: held.to_vec(), last, ..Default::default() }
    }

    /// The KEYS readout's three states: no note seen yet, keys held now, and none held with how
    /// long since the last note message. With no mode running the hover says the keys play the
    /// patch. Seen failing three ways: with the first state's words left out (`""` for `"KEYS
    /// none yet"`), with the held keys not counted (`"KEYS last 0:00 ago"` for `"KEYS 2 held"`),
    /// and with the last note not read (`"KEYS none yet"` for `"KEYS last 0:12 ago"`).
    #[test]
    fn keys_reads_none_yet_then_held_then_how_long_since_the_last() {
        let now = 1_000_000;
        let none = keys_chip(&seen(&[], None), None, [100; 3], now);
        assert_eq!((none.text.as_str(), none.color), ("KEYS none yet", SILK_DIM));
        let held = keys_chip(&seen(&[60, 64], Some(now - 300)), None, [100; 3], now);
        assert_eq!((held.text.as_str(), held.color), ("KEYS 2 held", VFD_CYAN));
        let last = keys_chip(&seen(&[], Some(now - 12_400)), None, [100; 3], now);
        assert_eq!((last.text.as_str(), last.color), ("KEYS last 0:12 ago", SILK_SOFT));
        assert_eq!(keys_chip(&seen(&[], Some(now - 75_000)), None, [100; 3], now).text, "KEYS last 1:15 ago");
        assert_eq!(keys_chip(&seen(&[], Some(now + 500)), None, [100; 3], now).text, "KEYS last 0:00 ago", "a note stamped after the frame's clock");
        for chip in [&none, &held, &last] {
            assert!(chip.tip.starts_with("Keys held on the synth's own keyboard as the app sees them"), "{}", chip.tip);
            assert!(chip.tip.ends_with("\nNo mode is running: the keys play the patch as it stands."), "{}", chip.tip);
        }
    }

    /// Keys held read as waiting for the voice when the running mode's keys wait for it and
    /// every panel's mixer volume stands at 0, and only then: one panel open, a mode that plays
    /// from the keys, no mode and no key held all read plainly. The hover says the mode follows
    /// the voice whatever the volumes. Seen failing with the waiting state taken out of
    /// `keys_chip` (`"KEYS 2 held"` for `"KEYS 2 held, waiting for your voice"`), and with it
    /// read from the mode alone, the volumes ignored (`"KEYS 2 held, waiting for your voice"` for
    /// `"KEYS 2 held"` with one panel open).
    #[test]
    fn keys_held_with_every_volume_shut_wait_for_the_voice() {
        let now = 1_000_000;
        let held = seen(&[60, 64], Some(now - 300));
        let talkbox = running();
        assert!(talkbox.keys_wait_for_voice);
        let waiting = keys_chip(&held, Some(&talkbox), [0; 3], now);
        assert_eq!((waiting.text.as_str(), waiting.color), ("KEYS 2 held, waiting for your voice", WARN_ORANGE));
        let open = keys_chip(&held, Some(&talkbox), [0, 0, 1], now);
        assert_eq!((open.text.as_str(), open.color), ("KEYS 2 held", VFD_CYAN), "one panel is open, so the keys sound");
        let chirp = PolicyStatus { name: "chirp".into(), keys_wait_for_voice: false, ..running() };
        assert_eq!(keys_chip(&held, Some(&chirp), [0; 3], now).text, "KEYS 2 held", "Chirp plays from the keys with no voice");
        assert_eq!(keys_chip(&held, None, [0; 3], now).text, "KEYS 2 held", "no mode runs, so no voice is waited for");
        assert_eq!(keys_chip(&seen(&[], Some(now - 5_000)), Some(&talkbox), [0; 3], now).text, "KEYS last 0:05 ago", "no key is held");
        let says = "\nTalkbox sets every panel's volume from your voice: once it has heard you, keys with no voice are silent.";
        for volumes in [[0; 3], [90; 3]] {
            let tip = keys_chip(&held, Some(&talkbox), volumes, now).tip;
            assert!(tip.ends_with(says), "{tip}");
        }
        let tip = keys_chip(&held, Some(&chirp), [0; 3], now).tip;
        assert!(!tip.contains("your voice") && !tip.contains("No mode"), "{tip}");
        // An agent's own policy is no Stage mode: it is named as its run names it.
        let own = PolicyStatus { name: "breath pad".into(), ..running() };
        assert!(keys_chip(&held, Some(&own), [0; 3], now).tip.contains("\nbreath pad sets every panel's volume from your voice"));
    }

    /// Which Stage modes leave held keys silent with no voice, read from each mode's own policy,
    /// and which do not: none does. docs/gui.md says so, so a mode added to the switch, or one that
    /// changes sides, fails here until the page is right. Seen failing with a mode counted as
    /// waiting whenever its policy reads the mic (`Policy::needs_voice`): all eight were listed
    /// as waiting.
    #[test]
    fn the_stage_modes_whose_keys_wait_for_the_voice() {
        let (mut wait, mut play) = (Vec::new(), Vec::new());
        for m in StageMode::ALL {
            if let Some(p) = m.policy(START_SENSITIVITY_DB, SingChords::Steady) {
                if p.keys_wait_for_voice() { &mut wait } else { &mut play }.push(m.label());
            }
        }
        assert_eq!(wait, [""; 0]);
        assert_eq!(play, ["Vocoder", "Talkbox", "Match", "Voice", "Sing", "Robot", StageMode::Chirp.label(), "Weird"]);
    }

    /// The switch lights the mode that runs. Seen failing with the switch lighting its own
    /// position: an agent's talkbox lit Off while the header read TALKBOX.
    #[test]
    fn the_switch_lights_the_mode_that_runs() {
        let talkbox = running();
        assert_eq!(lit_mode(Some(&talkbox), StageMode::Off, false), StageMode::Talkbox, "an agent's run lights its mode");
        assert_eq!(lit_mode(Some(&PolicyStatus { name: "sing".into(), ..running() }), StageMode::Sing, true), StageMode::Sing);
        assert_eq!(lit_mode(None, StageMode::Voice, true), StageMode::Voice, "a mode starting lights while it starts");
        assert_eq!(lit_mode(None, StageMode::Voice, false), StageMode::Off, "nothing runs");
        for m in StageMode::ALL.into_iter().filter(|m| *m != StageMode::Off) {
            let name = m.policy(START_SENSITIVITY_DB, SingChords::Steady).unwrap().name().to_string();
            assert_eq!(lit_mode(Some(&PolicyStatus { name, ..running() }), StageMode::Off, false), m);
        }
    }

    #[test]
    fn the_page_reads_a_running_beat_servo() {
        let s = ServoStatus {
            panel: 1,
            against: 0,
            target_hz: 3.0,
            beat_hz: Some(2.984),
            confidence: Some(0.91),
            locked: true,
            started_ms: 1_000,
            duration_ms: 600_000,
        };
        let (text, tip) = beat_line(&s, 43_500);
        assert_eq!(text, "CENTER against LEFT, 2.98 of 3.00 Hz, locked");
        assert_eq!(tip, "An assistant holds two panels at 3.00 Hz: locked, read with confidence 0.91, 0:42 / 10:00");
        let searching = ServoStatus { beat_hz: None, confidence: None, locked: false, ..s };
        let (text, tip) = beat_line(&searching, 2_000);
        assert_eq!(text, "CENTER against LEFT, no beat read yet");
        assert_eq!(tip, "An assistant holds two panels at 3.00 Hz: finding its side, 0:01 / 10:00");
    }

    /// Stage Mode driven as a person would, over a fake synth.
    pub(in crate::app) mod window {
        use std::path::PathBuf;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread::JoinHandle;
        use std::time::{Duration, Instant};

        use eframe::egui::Key;
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable;
        use ps3300_audio::{AudioHub, HubInput, Role, fixtures, wav};
        use ps3300_core::cc::mixer;
        use ps3300_core::hardware::CcTarget;
        use ps3300_core::preset::PresetLibrary;
        use ps3300_mcp::Ps3300McpServer;
        use ps3300_midi::{Claimant, Engine, EngineConfig, FakeSynth};

        use super::super::StageMode;
        use crate::app::{DEFAULT_WINDOW, Ps3300App};

        const SETTLE: usize = 8;

        #[test]
        fn saved_voice_replacement_needs_confirmation() {
            check_voice_change(true);
        }

        #[test]
        fn saved_voice_removal_needs_confirmation() {
            check_voice_change(false);
        }

        fn check_voice_change(replace: bool) {
            use eframe::egui::{Theme, accesskit::Role as AccessRole};
            use ps3300_audio::call::CallDevices;
            use ps3300_core::settings;
            use ps3300_core::voice_mix::{SavedVoice, VoiceMix};
            use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};

            let kept = SavedVoice { name: "Evening".into(), mix: VoiceMix { size: 21, ..Default::default() } };
            let live = if replace { VoiceMix { size: 47, ..kept.mix } } else { kept.mix };
            let (request, confirm) = if replace { ("Keep", "Replace Voice") } else { ("Forget", "Delete Voice") };
            for (size, theme) in [
                (crate::app::MIN_WINDOW, Theme::Dark),
                (crate::app::MIN_WINDOW, Theme::Light),
                (DEFAULT_WINDOW, Theme::Dark),
                (DEFAULT_WINDOW, Theme::Light),
            ] {
                let dir = Dir::new(&format!("saved-voice-{request}"));
                let mut start = settings::Settings::default();
                start.set_voice(live);
                start.vocoder_voices.push(kept.clone());
                let path = dir.0.join(settings::FILE_NAME);
                settings::save(&path, &start).unwrap();
                let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
                let _ends = Ends(engine.clone());
                let hub = Arc::new(AudioHub::new());
                let presets = dir.0.join("presets");
                let reach = Reach {
                    hub: hub.clone(),
                    open: Arc::new(|_, _| unreachable!()),
                    list: Arc::new(Vec::new),
                    presets: Arc::new(move |_| presets.clone()),
                };
                let home = SettingsHome::load(path, &settings::Flags::default(), reach);
                home.set_call_devices(Arc::new(CallDevices {
                    list: Box::new(Vec::new),
                    open: Box::new(|_, _, _, _| unreachable!()),
                    default: || None,
                    installed: || false,
                    watch: false,
                }));
                attach(&engine, home.clone());
                let server = Ps3300McpServer::with_hub(None, engine.clone(), home.library(), hub.clone());
                let mut h = window(engine.clone(), Some(server), &dir);
                h.set_size(size.into());
                h.input_mut().system_theme = Some(theme);
                let app = h.state_mut();
                app.test_open_stage(hub);
                app.stage_page.test_waits("vocoder");
                app.stage_page.voices = true;
                if replace {
                    app.stage_switch.voice_name = " evening ".into();
                }
                h.run_steps(SETTLE);
                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                let bounds = h.get_by_label("Voices").rect();
                assert!(bounds.contains_rect(h.get_by_label(confirm).rect()));
                assert!(bounds.contains_rect(h.get_by_label_contains("“Evening”").rect()));
                h.get_by_label("Cancel").click();
                h.run_steps(SETTLE);
                assert!(h.query_by_label(confirm).is_none());
                assert_eq!(home.saved().vocoder_voices, start.vocoder_voices);

                if replace {
                    h.get_by_role_and_label(AccessRole::TextInput, "KEEP AS").focus();
                    h.run_steps(2);
                    h.key_press(Key::Enter);
                    h.run_steps(SETTLE);
                    h.get_by_label(confirm);
                    h.state_mut().stage_switch.voice_name = "Sunset".into();
                    h.run_steps(2);
                    assert!(h.query_by_label(confirm).is_none());
                    h.state_mut().stage_switch.voice_name = " evening ".into();
                }
                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                h.get_by_label(confirm);
                h.get_by_label("Close window").click();
                h.run_steps(SETTLE);
                assert!(!h.state().stage_page.voices);
                h.state_mut().stage_page.voices = true;
                h.run_steps(SETTLE);
                assert!(h.query_by_label(confirm).is_none());

                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                h.get_by_label(confirm);
                h.state_mut().stage_page.test_waits("talkbox");
                h.run_steps(SETTLE);
                h.state_mut().stage_page.test_waits("vocoder");
                h.run_steps(SETTLE);
                assert!(h.query_by_label(confirm).is_none());

                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                h.get_by_label(confirm);
                home.change(&engine, "test", |s| s.vocoder_voices[0].mix.size = 9).unwrap();
                h.run_steps(2);
                assert!(h.query_by_label(confirm).is_none());
                home.change(&engine, "test", |s| s.vocoder_voices[0] = kept.clone()).unwrap();
                h.run_steps(2);
                assert!(h.query_by_label(confirm).is_none());

                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                h.get_by_label(confirm);
                home.change(&engine, "test", |s| s.set_voice(VoiceMix::default())).unwrap();
                h.run_steps(2);
                assert!(h.query_by_label(confirm).is_none());
                home.change(&engine, "test", |s| s.set_voice(live)).unwrap();
                h.run_steps(2);
                assert_eq!(home.saved().vocoder_voices, start.vocoder_voices);

                h.get_by_label(request).click();
                h.run_steps(SETTLE);
                h.get_by_label(confirm).click();
                h.run_steps(SETTLE);
                let expected = if replace { vec![SavedVoice { name: "evening".into(), mix: live }] } else { Vec::new() };
                assert!(frames_until(&mut h, |_| home.saved().vocoder_voices == expected, 3000));
                assert_eq!(home.saved().voice(), live);
                h.state_mut().stage_switch.voice_name = "New voice".into();
                h.run_steps(2);
                h.get_by_label("Keep").click();
                assert!(frames_until(&mut h, |_| home.saved().vocoder_voices.last()
                    .is_some_and(|v| v.name == "New voice" && v.mix == live), 3000));
            }
        }

        /// A library directory of the test's own, removed when dropped.
        pub(in crate::app) struct Dir(pub(in crate::app) PathBuf);

        impl Dir {
            pub(in crate::app) fn new(tag: &str) -> Self {
                Self(ps3300_core::test_dir::fresh(&format!("window-stage-{tag}")))
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        /// An input looping a sound, the mic's golden "ah" among them, until dropped: a failing
        /// assertion stops its thread as a pass does.
        pub(in crate::app) struct Mic {
            stop: Arc<AtomicBool>,
            pub(in crate::app) stream_error: Arc<AtomicBool>,
            thread: Option<JoinHandle<()>>,
        }

        impl Drop for Mic {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::SeqCst);
                if let Some(t) = self.thread.take() {
                    let _ = t.join();
                }
            }
        }

        fn mic() -> (Arc<AudioHub>, Mic) {
            mic_while(Arc::new(AtomicBool::new(true)))
        }

        /// `mic`, with the "ah" only while `voiced` is set and silence while it is not.
        fn mic_while(voiced: Arc<AtomicBool>) -> (Arc<AudioHub>, Mic) {
            let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
            let hub = Arc::new(AudioHub::new());
            let mic = feed(&hub, Role::Mic, x, sr, voiced);
            (hub, mic)
        }

        /// `x` over and over on the hub's `role` in real time, while `voiced` is set, and silence while
        /// it is not.
        pub(in crate::app) fn feed(hub: &AudioHub, role: Role, x: Vec<f32>, sr: u32, voiced: Arc<AtomicBool>) -> Mic {
            let name = if role == Role::Mic { "Test Mic" } else { "Test Synth" };
            let (input, mut w) = HubInput::synthetic(name, 0, sr);
            w.push(&x[..160]);
            hub.insert(role, input);
            let stop = Arc::new(AtomicBool::new(false));
            let stream_error = Arc::new(AtomicBool::new(false));
            let fail = stream_error.clone();
            let flag = stop.clone();
            let thread = std::thread::spawn(move || {
                let start = Instant::now();
                let mut pushed = 160usize;
                while !flag.load(Ordering::SeqCst) {
                    if fail.swap(false, Ordering::SeqCst) {
                        w.stream_error();
                    }
                    let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + 160;
                    while pushed < due {
                        let i = pushed % x.len();
                        let n = 160.min(x.len() - i);
                        if voiced.load(Ordering::SeqCst) {
                            w.push(&x[i..i + n]);
                        } else {
                            w.push(&vec![0.0; n]);
                        }
                        pushed += n;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            });
            Mic { stop, stream_error, thread: Some(thread) }
        }

        /// Ends whatever runs on the engine when a test leaves, by its last line or by a failed
        /// assertion: the PANIC stops a Stage run at its next tick, then the worker stops. Made
        /// after the window, so it drops before it. Without it a check that fails with a mode
        /// running leaves the run to the switch's own close.
        pub(in crate::app) struct Ends(pub(in crate::app) Arc<Engine>);

        impl Drop for Ends {
            fn drop(&mut self) {
                self.0.stop_and_panic();
                self.0.shutdown();
            }
        }

        /// Draw frames until `done` or `ms` have passed; whether `done` came.
        pub(in crate::app) fn frames_until(h: &mut Harness<'static, Ps3300App>, mut done: impl FnMut(&Harness<'static, Ps3300App>) -> bool, ms: u64) -> bool {
            let until = Instant::now() + Duration::from_millis(ms);
            loop {
                h.step();
                if done(h) {
                    return true;
                }
                if Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// The middle of the front of `key` on Stage's page, which is a white one.
        pub(in crate::app) fn key_on_page(h: &Harness<'static, Ps3300App>, key: u8) -> eframe::egui::Pos2 {
            let whites = (48..=96u8).filter(|k| [0, 2, 4, 5, 7, 9, 11].contains(&(k % 12))).collect::<Vec<_>>();
            let board = h.get_by_label("Keyboard C3 to C7").rect();
            let n = whites.iter().position(|k| *k == key).unwrap() as f32;
            eframe::egui::Pos2::new(board.left() + board.width() * (n + 0.5) / whites.len() as f32, board.bottom() - 0.2 * board.height())
        }

        pub(in crate::app) fn window(engine: Arc<Engine>, server: Option<Ps3300McpServer>, dir: &Dir) -> Harness<'static, Ps3300App> {
            let [w, h] = DEFAULT_WINDOW;
            let lib = PresetLibrary::new(dir.0.clone());
            Harness::builder().with_size((w, h)).build_eframe(move |cc| {
                let app = Ps3300App::new(None, cc, engine, lib, 3300, true);
                match server {
                    Some(s) => app.with_stage_server(s),
                    None => app,
                }
            })
        }

        pub(in crate::app) fn wait_until(mut done: impl FnMut() -> bool, ms: u64) -> bool {
            let until = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < until {
                if done() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            done()
        }

        /// On Stage a letter key neither plays nor ends an agent's control, so a stray key cannot
        /// stop an agent's run with a PANIC in the middle of a performance. Seen failing with the
        /// computer keys playing on Stage: A ended the lease and sent a PANIC.
        #[test]
        fn keys_on_stage_neither_play_nor_take_the_synth_from_an_agent() {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let dir = Dir::new("keys");
            let mut h = window(engine.clone(), None, &dir);
            h.state_mut().test_open_stage(Arc::new(AudioHub::new()));
            h.run_steps(SETTLE);
            let agent = Claimant { id: 9, label: "MCP session 9 (test agent)".into() };
            engine.claim_control(&agent, true, Duration::ZERO).expect("nobody held it");
            let panics = engine.panic_count();
            h.key_down(Key::A);
            h.run_steps(SETTLE);
            h.key_up(Key::A);
            h.run_steps(2);
            assert!(engine.control_status().lease.is_some(), "the agent still has control");
            assert_eq!(engine.panic_count(), panics, "no PANIC");
            let on = fake.received().iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0).count();
            assert_eq!(on, 0, "nothing sounded: {:?}", fake.received());
            engine.shutdown();
        }

        /// A drone on two panels lights exactly their two rings, on a fake synth and from what was
        /// sent to it: the engine status names such a drone as one on all panels. The keys go out
        /// with a PANIC. Seen failing with the two panels' keys given to all three ("LEFT and RIGHT
        /// light") and with note offs and All Notes Off not followed ("the PANIC puts them out").
        #[test]
        fn a_drone_on_two_panels_lights_two_rings() {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
            let dir = Dir::new("rings");
            let _ends = Ends(engine.clone());
            assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
            let mut h = window(engine.clone(), None, &dir);
            h.state_mut().test_open_stage(Arc::new(AudioHub::new()));
            // Held before the rings open: they light it all the same.
            engine.sustain(&[(57, Some(0)), (57, Some(2))], 90, 60_000).expect("the drone starts");
            h.run_steps(SETTLE);
            h.get_by_label("SET UP").click();
            h.run_steps(2);
            h.get_by_label("DISPLAY RINGS").click();
            h.run_steps(2);
            h.get_by_label("SET UP").click();
            let lit = |h: &Harness<'static, Ps3300App>| h.query_by_label_contains("Keys held: LEFT A3; CENTER none; RIGHT A3.").is_some();
            assert!(frames_until(&mut h, lit, 3_000), "LEFT and RIGHT light");
            engine.stop_and_panic();
            let out = |h: &Harness<'static, Ps3300App>| h.query_by_label_contains("Keys held: LEFT none; CENTER none; RIGHT none.").is_some();
            assert!(frames_until(&mut h, out, 3_000), "the PANIC puts them out");
        }

        /// SET UP's KEYS over a real Talkbox run on a fake synth, read from the engine's own count of the
        /// synth's keyboard. Nothing seen reads "none yet"; a key pressed while the voice sounds
        /// reads held; the voice gone quiet, the key goes on and reads held; let go, it reads how
        /// long ago and the panels shut. Seen failing with the first state's words left out (no
        /// "none yet"), with the held keys not counted (no "1 held"), with the last note
        /// not read (no "last 0:00 ago"), and with Talkbox's key voice taken out: the quiet
        /// shut every panel on the held key.
        #[test]
        fn keys_on_stage_follow_the_synths_keyboard_and_play_with_no_voice() {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let dir = Dir::new("keys-readout");
            let voiced = Arc::new(AtomicBool::new(true));
            let (hub, _mic) = mic_while(voiced.clone());
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
            assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
            let mut h = window(engine.clone(), Some(server), &dir);
            let _ends = Ends(engine.clone());
            h.state_mut().test_open_stage(hub);
            h.run_steps(SETTLE);
            let shows = |h: &Harness<'static, Ps3300App>, text: &str| h.query_by_label(text).is_some();
            h.get_by_label("SET UP").click();
            h.run_steps(SETTLE);
            assert!(shows(&h, "none yet"), "nothing has come from the synth's keyboard");
            h.state_mut().choose_stage_mode(StageMode::Talkbox);
            assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_some(), 5_000), "Talkbox runs: {:?}", h.state().stage_switch.problem());
            let volumes = || mixer::CH_VOLUME.map(|cc| engine.live_patch().get(CcTarget::Mixer, cc));
            assert!(frames_until(&mut h, |_| volumes().iter().any(|v| *v > 0), 5_000), "the voice opens a panel: {:?}", volumes());
            fake.play_key(60, true);
            assert!(frames_until(&mut h, |h| shows(h, "1 held"), 5_000), "a key held while the voice sounds");
            assert_eq!(engine.status().keyboard_notes_seen.held, vec![60], "the count the status tool reports");
            voiced.store(false, Ordering::SeqCst);
            // Well past the 0.6 s the voice keeps the lead, and the 1.5 s its level takes to fall.
            let quiet = Instant::now() + Duration::from_secs(2);
            assert!(frames_until(&mut h, |_| Instant::now() >= quiet, 5_000));
            assert!(shows(&h, "1 held") && volumes().iter().any(|v| *v > 0), "the key goes on with no voice: volumes {:?}", volumes());
            fake.play_key(60, false);
            assert!(frames_until(&mut h, |h| shows(h, "last 0:00 ago"), 5_000), "the key was let go");
            assert!(frames_until(&mut h, |_| volumes() == [0; 3], 5_000), "no key and no voice shut every panel: {:?}", volumes());
            h.state_mut().choose_stage_mode(StageMode::Off);
            assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_none(), 5_000), "the run stops");
        }

        /// A key held on Stage's screen is let go when the window loses the focus and when Stage
        /// closes, while it sounds and with the mode running on, on a synth in either MIDI mode.
        /// Seen failing with each `let_go_keys` taken out of the frame in turn: 60 went on.
        #[test]
        fn keys_held_on_stage_are_let_go_with_the_focus_and_with_stage() {
            for (tag, multi_channel, channel) in [("stage-keys", true, 0u8), ("stage-keys-single", false, 5)] {
                let fake = FakeSynth::new();
                let layout = ps3300_midi::WireLayout { global_channel: 5, multi_channel };
                let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), layout, ..Default::default() });
                let dir = Dir::new(tag);
                let hub = Arc::new(AudioHub::new());
                let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
                assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
                let mut h = window(engine.clone(), Some(server), &dir);
                let _ends = Ends(engine.clone());
                h.state_mut().test_open_stage(hub);
                h.run_steps(SETTLE);
                h.state_mut().choose_stage_mode(StageMode::Match);
                assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_some(), 5_000), "Match runs: {:?}", h.state().stage_switch.problem());
                assert!(frames_until(&mut h, |h| h.state().stage_page.test_player().plays_here, 5_000), "its keyboard is lit");
                let sent = |status: u8| fake.received().iter().filter(|m| m.len() == 3 && m[0] == status | channel && m[1] == 60).count();
                for (n, end) in ["the focus", "Stage"].into_iter().enumerate() {
                    let at = key_on_page(&h, 60);
                    h.drag_at(at);
                    assert!(frames_until(&mut h, |_| sent(0x90) == n + 1, 5_000), "{tag}: 60 sounds before {end} goes");
                    assert_eq!(sent(0x80), n, "{tag}: 60 is held");
                    let gone = Instant::now();
                    if end == "Stage" {
                        h.state_mut().stage = false;
                    } else {
                        h.event(eframe::egui::Event::WindowFocused(false));
                        h.input_mut().focused = false;
                    }
                    assert!(frames_until(&mut h, |_| sent(0x80) == n + 1, 1_000), "{tag}: 60 goes on without {end}");
                    assert!(gone.elapsed() < Duration::from_millis(1_000), "let go, and not run out");
                    assert!(h.state().stage_switch.run().is_some(), "the mode runs on");
                    h.event(eframe::egui::Event::WindowFocused(true));
                    h.input_mut().focused = true;
                    h.run_steps(2);
                    h.drop_at(at);
                    h.run_steps(2);
                }
                h.state_mut().choose_stage_mode(StageMode::Off);
                assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_none(), 5_000), "the run stops");
            }
        }

        /// A push held on Stage is let go when the window loses the focus and when Stage closes, with
        /// the mode running on. Seen failing with each `let_go_push` taken out of the frame in turn:
        /// the push stayed.
        #[test]
        fn a_push_held_on_stage_is_let_go_with_the_focus_and_with_stage() {
            use ps3300_core::cc::panel;
            use ps3300_core::hardware::CcTarget;
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let dir = Dir::new("stage-push");
            let hub = Arc::new(AudioHub::new());
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
            assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
            let mut h = window(engine.clone(), Some(server), &dir);
            let _ends = Ends(engine.clone());
            h.state_mut().test_open_stage(hub);
            h.run_steps(SETTLE);
            h.state_mut().choose_stage_mode(StageMode::Talkbox);
            assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_some(), 5_000), "Talkbox runs: {:?}", h.state().stage_switch.problem());
            let int = || engine.live_patch().get(CcTarget::Panel(0), panel::RESO_INT);
            for end in ["the focus", "Stage"] {
                h.state_mut().stage_switch.press_push(0.0);
                // The page says it at every frame, so the test does before each.
                let pushed = Instant::now() + Duration::from_secs(5);
                while int() != 127 {
                    assert!(Instant::now() < pushed, "the push does nothing before {end} goes");
                    h.state_mut().stage_switch.press_push(1.0);
                    h.step();
                    std::thread::sleep(Duration::from_millis(5));
                }
                if end == "Stage" {
                    h.state_mut().stage = false;
                } else {
                    h.event(eframe::egui::Event::WindowFocused(false));
                    h.input_mut().focused = false;
                }
                let gone = Instant::now() + Duration::from_secs(1);
                while int() == 127 {
                    assert!(Instant::now() < gone, "the push stays without {end}");
                    h.state_mut().stage_switch.press_push(1.0);
                    h.step();
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(h.state().stage_switch.run().is_some(), "the mode runs on");
                h.event(eframe::egui::Event::WindowFocused(true));
                h.input_mut().focused = true;
                h.run_steps(2);
            }
            h.state_mut().choose_stage_mode(StageMode::Off);
            assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_none(), 5_000), "the run stops");
        }

        /// A trajectory started from the window while a mode runs stops the mode, and Stage says
        /// which trajectory did it, under STOPPED, until it is read or a mode is picked. Seen failing
        /// with the run's stop text given no name: "a trajectory or a MIDI file playback started" in
        /// place of "trajectory Cluster to Chord started".
        #[test]
        fn a_mode_stopped_by_a_trajectory_says_which_one_on_stage() {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let dir = Dir::new("stopped-by-trajectory");
            let (hub, _mic) = mic();
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
            assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
            let mut h = window(engine.clone(), Some(server), &dir);
            let _ends = Ends(engine.clone());
            h.state_mut().test_open_stage(hub);
            h.run_steps(SETTLE);
            h.state_mut().choose_stage_mode(StageMode::Weird);
            assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_some(), 5_000), "Weird runs: {:?}", h.state().stage_switch.problem());
            h.state_mut().play_cluster_to_chord();
            assert!(frames_until(&mut h, |h| h.state().stage_switch.problem().is_some(), 5_000), "the mode stopped");
            h.run_steps(2);
            let problem = h.state().stage_switch.problem().map(str::to_string).unwrap_or_default();
            let (shown, idle) = (h.query_all_by_label(&problem).count(), h.query_by_label("STOPPED").is_some());
            assert_eq!(
                problem,
                "Stage switch: Weird stopped: the policy stopped: trajectory Cluster to Chord started, and it rewrites the sound every tick \
                 (a fine trajectory's dumps also hold back the CCs of the fields it streams), so the policy's writes would be lost"
            );
            assert!(shown >= 1 && idle, "shown on Stage {shown} times, the header reading no mode: {idle}");
        }

        /// A sensitivity the mode cannot take, because it stopped between two frames, is a
        /// refusal: it stands and the history marks it. Seen failing with the error said as a
        /// plain notice: nothing stood and the history read it as news.
        #[test]
        fn a_sensitivity_the_stopped_mode_cannot_take_is_a_refusal() {
            let fake = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let dir = Dir::new("sensitivity");
            let (hub, _mic) = mic();
            let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
            let watch = server.clone();
            assert!(wait_until(|| engine.status().connection.is_connected(), 3_000), "the fake synth is on the port");
            let mut h = window(engine.clone(), Some(server), &dir);
            h.state_mut().test_open_stage(hub);
            h.run_steps(SETTLE);
            h.state_mut().choose_stage_mode(StageMode::Talkbox);
            let until = Instant::now() + Duration::from_secs(3);
            while h.state().stage_switch.run().is_none() && Instant::now() < until {
                h.step();
                std::thread::sleep(Duration::from_millis(10));
            }
            let id = h.state().stage_switch.run().expect("Talkbox runs").to_string();
            // The run ends with no frame drawn, so the switch has not read it when the slider moves.
            assert!(watch.stop_window_policy(&id, "stopped between two frames"));
            assert!(wait_until(|| watch.window_policy_ended(&id).is_some(), 3_000), "the run ended");
            h.state_mut().move_sensitivity(0.0);
            let (standing, log) = h.state().test_refusals();
            assert!(standing.as_deref().is_some_and(|r| r.starts_with("Sensitivity not applied: ")), "{standing:?}");
            assert!(log.first().is_some_and(|(refused, text)| *refused && text.starts_with("Sensitivity not applied: ")), "{log:?}");
            // The next frame reads the stop, which the switch keeps on Stage until a mode is picked.
            h.run_steps(2);
            let problem = h.state().stage_switch.problem().map(str::to_string);
            assert!(problem.as_deref().is_some_and(|p| p.starts_with("Stage switch: Talkbox stopped: ")), "{problem:?}");
            assert!(h.query_by_label("STOPPED").is_some() && h.query_all_by_label_contains(problem.as_deref().unwrap_or_default()).count() >= 1, "shown on Stage");
            engine.shutdown();
        }
    }
}
