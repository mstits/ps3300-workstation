//! The signal path on the pages that play: which panels are on, where the app listens, what came back
//! when it last listened, and what of the microphone and of Call is open. Read from the engine, the hub
//! and the server before each frame, never from what a page last asked for. It changes nothing.
//!
//! As the sound check does, the app leaves the line in egui's memory and the pages draw it from there.

use std::sync::Arc;

use ps3300_audio::hub::{REWIND_SECONDS, being_recorded};
use ps3300_audio::looper::LoopState;
use ps3300_audio::{HubInput, Role};
use ps3300_core::cc::{PANEL_NAMES, mixer};
use ps3300_mcp::heard::listed;

use super::*;

/// What a page says, and whether something a person may not know of is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Said {
    whole: String,
    brief: String,
    open: bool,
}

impl Said {
    fn new(whole: impl Into<String>, brief: impl Into<String>) -> Self {
        Self { whole: whole.into(), brief: brief.into(), open: false }
    }

    fn open(whole: impl Into<String>, brief: impl Into<String>) -> Self {
        Self { open: true, ..Self::new(whole, brief) }
    }

    fn color(&self) -> Color32 {
        if self.open { WARN_ORANGE } else { SILK_SOFT }
    }
}

/// The path of one frame.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Path {
    /// Panels, input and level.
    line: Said,
    /// The microphone, then the loop where it holds a voice, then Call.
    private: Vec<Said>,
    details: String,
}

fn id() -> egui::Id {
    egui::Id::unique("signal path")
}

fn path(ctx: &egui::Context) -> Path {
    ctx.data(|d| d.get_temp(id())).unwrap_or_default()
}

impl Path {
    fn whole(&self) -> String {
        let private: Vec<&str> = self.private.iter().map(|s| s.whole.as_str()).collect();
        format!("{}\n{}\n{}", self.line.whole, private.join(" "), self.details)
    }

    /// One row. What is open comes first and in orange, so that a short row cuts off the rest.
    fn row(&self, px: f32) -> egui::text::LayoutJob {
        let mut job = egui::text::LayoutJob::default();
        let mut parts: Vec<&Said> = self.private.iter().chain([&self.line]).filter(|s| !s.brief.is_empty()).collect();
        parts.sort_by_key(|s| !s.open);
        let font = egui::FontId::proportional(px);
        for (i, part) in parts.into_iter().enumerate() {
            if i > 0 {
                job.append(" · ", 0.0, egui::TextFormat::simple(font.clone(), SILK_SOFT));
            }
            job.append(&part.brief, 0.0, egui::TextFormat::simple(font.clone(), part.color()));
        }
        job
    }
}

/// The lettering of a row in a page's own window.
pub(super) const SMALL: f32 = 11.0;

/// The path in few words and one row, or with `wraps` in the rows it takes. The rest of it is on hover.
pub(super) fn row(ui: &mut Ui, px: f32, wraps: bool) {
    let path = path(ui.ctx());
    let label = egui::Label::new(path.row(px));
    ui.add(if wraps { label.wrap() } else { label.truncate() }).on_hover_text(path.whole());
}

/// The path in one row right of `header`, a page's closed Details, so that it takes no line of its own.
pub(super) fn beside(ui: &mut Ui, header: &egui::Response) {
    let x = egui::Rangef::new(header.rect.right() + 10.0, ui.max_rect().right());
    let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_x_y_ranges(x, header.rect.y_range())).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row(&mut row_ui, SMALL, false);
}

/// The whole path, after what the page itself says of it (`own`).
pub(super) fn show(ui: &mut Ui, own: &str) {
    let path = path(ui.ctx());
    let line = if own.is_empty() { path.line.whole.clone() } else { format!("{own} {}", path.line.whole) };
    ui.colored_label(path.line.color(), line);
    ui.horizontal_wrapped(|ui| {
        for said in &path.private {
            ui.colored_label(said.color(), &said.whole);
        }
    });
}

/// The device, the levels and the cable, for a page's Details.
pub(super) fn details(ui: &mut Ui) {
    ui.label(path(ui.ctx()).details);
}

/// `show` with its Details under it.
pub(super) fn show_with_details(ui: &mut Ui, own: &str) {
    show(ui, own);
    ui.push_id("signal path details", |ui| ui.collapsing("Details", details));
}

/// What of the microphone is open, the gravest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Ears {
    /// A recorder reads the microphone.
    recorded: bool,
    /// A recorder reads the vocoder's sound of a live voice.
    through_vocoder: bool,
    /// The loop takes up a voice.
    loop_records: bool,
    /// A recorder reads the loop, which holds a voice.
    loop_recorded: bool,
    /// Recorded inputs that are none of the app's own.
    others: Vec<String>,
    /// A mode or the vocoder plays on what the microphone hears.
    shapes: bool,
    open: bool,
    replays: bool,
    loop_holds: bool,
}

impl Ears {
    fn said(&self) -> Vec<Said> {
        let mic = if self.recorded {
            Said::open("The microphone is being recorded.", "mic being recorded")
        } else if self.through_vocoder {
            Said::open("Your voice is being recorded through the vocoder.", "voice being recorded")
        } else if self.loop_records {
            Said::open("The loop is recording your voice.", "loop records your voice")
        } else if self.loop_recorded {
            Said::open("The loop is being recorded, and it holds your voice.", "voice being recorded")
        } else if !self.others.is_empty() {
            let names = listed(&self.others.iter().map(String::as_str).collect::<Vec<_>>());
            let are = if self.others.len() == 1 { "is" } else { "are" };
            Said::open(format!("{names} {are} being recorded too."), format!("{names} being recorded"))
        } else if self.shapes {
            Said::new("The microphone is open and shapes the sound now. It is not being recorded.", "mic open, not recorded")
        } else if self.open {
            Said::new(
                format!("The microphone is open but not being recorded. The app keeps its last {REWIND_SECONDS} seconds in memory and drops them."),
                "mic open, not recorded",
            )
        } else if self.replays {
            Said::new("The microphone is closed. A saved voice plays in its place.", "mic closed")
        } else {
            Said::new("The microphone is closed.", "mic closed")
        };
        let holds = self.loop_holds && !self.loop_records && !self.loop_recorded;
        let holds = holds.then(|| Said::new("The loop holds a recording of your voice until you clear it.", "loop holds your voice"));
        [mic].into_iter().chain(holds).collect()
    }
}

fn call_said(on: bool, private: bool) -> Said {
    match (on, private) {
        (false, _) => Said::new("Call is off.", "Call off"),
        (true, true) => Said::new("Call is muted.", "Call muted"),
        (true, false) => Said::open("Call is open: people on a call hear this.", "Call is open"),
    }
}

fn is_or_are(names: &[&str]) -> &'static str {
    if names.len() == 1 { "is" } else { "are" }
}

/// The mixer's switches, and its volumes where they stand still.
fn panels_said(on: [bool; 3], zero: [bool; 3]) -> Said {
    let named = |of: &dyn Fn(usize) -> bool| (0..3).filter(|&i| of(i)).map(|i| PANEL_NAMES[i]).collect::<Vec<_>>();
    let (open, off, silent) = (named(&|i| on[i] && !zero[i]), named(&|i| !on[i]), named(&|i| on[i] && zero[i]));
    let mut said = match open.as_slice() {
        [] if off.len() == 3 => "No panel is switched on.".into(),
        [] => String::new(),
        names => format!("{} {} on.", listed(names), is_or_are(names)),
    };
    if !off.is_empty() && off.len() < 3 {
        said += &format!(" {} {} switched off.", listed(&off), is_or_are(&off));
    }
    if !silent.is_empty() {
        let have = if silent.len() == 1 { "has its volume" } else { "have their volumes" };
        said += &format!(" {} {have} at zero.", listed(&silent));
    }
    let brief = match open.len() {
        0 => "no panel on".into(),
        3 => "all three on".into(),
        _ => format!("{} on", listed(&open)),
    };
    Said::new(said.trim_start(), brief)
}

impl Ps3300App {
    /// Leave the path for the pages of this frame.
    pub(super) fn signal_path_pages(&self, ctx: &egui::Context) {
        let path = self.signal_path();
        ctx.data_mut(|d| d.insert_temp(id(), path));
    }

    fn signal_path(&self) -> Path {
        let input = self.hub.input(Role::Synth);
        let (panels, heard) = (self.panels_on(), self.last_heard());
        let (listens, level) = match &input {
            None => (Said::new("The app is not listening to the synth. Choose its input in Settings.", "no input chosen"), Said::default()),
            Some(i) => {
                let on = format!("{}, input {}", i.device, i.channel + 1);
                let listens = if i.is_live() { format!("The app listens to the synth on {on}.") } else { format!("No sound comes from {on}.") };
                let brief = format!("{} input {}", i.device, i.channel + 1);
                let level = match &heard {
                    Some(h) if h.listened_on(i) => Said::new(self.at(h, h.in_short()), self.at(h, h.in_brief())),
                    Some(_) => Said::new("The input has changed since the last check.", "not checked"),
                    None => Said::new("It has not checked the sound yet.", "not checked"),
                };
                (Said::new(listens, brief), level)
            }
        };
        let parts = [&panels, &listens, &level];
        let join = |of: &dyn Fn(&Said) -> &str, by: &str| parts.iter().map(|p| of(p)).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(by);
        let mut details = match &input {
            Some(i) => format!(
                "{}, input {}, {} Hz. The cable goes from the synth's main audio output to that input.",
                i.device,
                i.channel + 1,
                i.sample_rate
            ),
            None => "The cable goes from the synth's main audio output to an input of your audio interface.".into(),
        };
        if let (Some(i), Some(h)) = (&input, &heard)
            && h.listened_on(i)
        {
            details += &format!(" {}", h.details());
        }
        let call = self.hub.call_status();
        let mut private = self.ears(input.as_ref()).said();
        private.push(call_said(call.on, call.private));
        Path { line: Said::new(join(&|s| &s.whole, " "), join(&|s| &s.brief, " · ")), private, details }
    }

    /// What plays now. A mode moves the volumes itself up to 100 times a second, down to nothing too,
    /// so under one the switches alone are said.
    fn panels_on(&self) -> Said {
        if !self.engine.status().on_hardware() {
            return Said::new("The PS-3300 is not connected.", "synth not connected");
        }
        if !self.engine.has_edit_buffer() {
            return Said::new("The app has not read the synth yet.", "synth not read yet");
        }
        let live = self.engine.live_patch();
        let get = |cc| live.get(CcTarget::Mixer, cc);
        let moves = self.engine.policy_status().is_some();
        // As the switch's value is read everywhere: 64 and up is on.
        panels_said(mixer::CH_ON.map(|cc| get(cc) >= 64), mixer::CH_VOLUME.map(|cc| !moves && get(cc) == 0))
    }

    fn ears(&self, synth: Option<&Arc<HubInput>>) -> Ears {
        let hub = &self.hub;
        let mic = hub.input(Role::Mic).filter(|i| i.is_open());
        let (vocoded, looped) = (hub.vocoded(), hub.looper());
        let same = |a: Option<&Arc<HubInput>>, b: &Arc<HubInput>| a.is_some_and(|a| Arc::ptr_eq(a, b));
        let live_voice = hub.vocodes_a_live_voice();
        // An input that hears the room is the microphone's, whatever it was chosen for.
        let synth_is_mic = synth.is_some_and(|i| i.is_open() && i.was_microphone()) || hub.synth_input_note().is_some();
        let loop_holds = looped.as_ref().is_some_and(|l| l.has_private_audio());
        let mut ears = Ears {
            shapes: live_voice || self.guard_server.as_ref().is_some_and(|s| s.a_run_reads_the_mic()),
            open: mic.as_ref().is_some_and(|m| !m.is_replay()) || synth_is_mic,
            replays: hub.replaying_voice(),
            loop_holds,
            ..Ears::default()
        };
        ears.loop_records = (live_voice || synth_is_mic)
            && looped.as_ref().is_some_and(|l| matches!(l.status().state, LoopState::Recording | LoopState::Overdubbing));
        for i in being_recorded() {
            // The tests of one process share the list, and each has its own hub.
            #[cfg(test)]
            if !(same(looped.as_ref().map(|l| l.track()), &i) || same(vocoded.as_ref(), &i) || same(synth, &i) || same(mic.as_ref(), &i))
                && i.device != tests::alone(hub)
            {
                continue;
            }
            if same(looped.as_ref().map(|l| l.track()), &i) {
                ears.loop_recorded |= loop_holds;
            } else if same(vocoded.as_ref(), &i) {
                ears.through_vocoder |= live_voice;
            } else if same(synth, &i) {
                ears.recorded |= synth_is_mic;
            } else if i.is_replay() {
                // A saved voice.
            } else if same(mic.as_ref(), &i) || i.was_microphone() {
                ears.recorded = true;
            } else {
                ears.others.push(i.device.clone());
            }
        }
        ears
    }
}

#[cfg(test)]
mod tests;
