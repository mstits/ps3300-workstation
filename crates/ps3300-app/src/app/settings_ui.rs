//! The Settings window: every saved setting with a control, drawn over the workstation after the
//! workstation's own pass ([`WithSettings`]), so it opens over any screen. It opens by itself on
//! its setup page ([`setup_ui`]) at a launch with no settings file, and on the settings with the
//! toolbar's Settings button or Cmd+, at any time.
//!
//! It is not an egui plugin: in a debug build egui tells every plugin about the widget under the
//! pointer while it builds that widget, and a plugin drawing a window holds its own lock then, so
//! the window stalled the moment the pointer moved over it.
//!
//! A control the person changes is saved at once, and what applies while the program runs (the
//! MIDI port, the Global channel, the synth input, the microphone, the presets folder) takes
//! effect at once. Only the keys the person changed are laid onto the file as it is at that
//! moment, so an agent's change made while the window was open is not put back. The save and the
//! switch of an audio input run on a thread of their own: opening a device can take seconds, and
//! the window keeps drawing.
//!
//! The rest is saved for the next launch, and each such row says so. A launch flag given for this
//! run wins over its setting until the program closes; its row says that too. Closing the window
//! writes the file when there is none, so the next launch is no first launch.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Align2, Color32, RichText, Sense, Vec2};
use ps3300_audio::call::{self, DriverState, OutputDevice};
use ps3300_audio::consent::Permission;
use ps3300_audio::hub::{InputDevice, Role};
use ps3300_core::settings::{self, Applies, AudioInput, CallOutput, EchoPreset, MidiMode, Settings, SingChords, SingKey, SingMeter, SingPitch, SingScale, Tonic, ToolList};
use ps3300_core::strike::Sloppy;
use ps3300_mcp::loop_tools::{LoopDesk, StopTiming};
use ps3300_mcp::server::{ALLOW_PROGRAM_WRITES, STORED_PROGRAMS};
use ps3300_mcp::settings_tools::{Changed, SettingsHome};
use ps3300_midi::Engine;

use crate::{app::pick_file, echo_ui};

#[path = "setup_ui.rs"]
pub mod setup_ui;

/// The window's title on its settings.
pub const TITLE: &str = "Settings";
/// Its title on the setup page, and the button that goes there.
const SETUP_TITLE: &str = "Set up";

/// Which page the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The five rows of a first launch ([`setup_ui`]).
    Setup,
    /// Every setting.
    All,
    Permissions(Option<MicAction>),
    /// The switch for program writes; true while it asks to be confirmed.
    Programs(bool),
    InputFolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MicAction {
    Record,
    Read,
}

/// How often the window redraws while it is open, so the level meters move.
const METER_REDRAW: Duration = Duration::from_millis(100);

/// How far back a level meter reads.
const METER_WINDOW_S: f32 = 0.3;

/// The quietest level a meter shows, dBFS; quieter reads as empty.
const METER_FLOOR_DB: f32 = -60.0;

/// Width of the control column.
const CONTROL_WIDTH: f32 = 260.0;

/// Widths of an input's picker and its level meter. In Set up they share a row with their name, the
/// channel and Check the sound, and the row has to end inside `WINDOW_SIZE`.
const PICKER_WIDTH: f32 = 190.0;
const METER_WIDTH: f32 = 140.0;

/// The window's size when the workstation has room for it all.
const WINDOW_SIZE: Vec2 = Vec2::new(640.0, 814.0);

/// The key Sing's chords are in: no key, major, minor or auto, and the key's note for major or
/// minor.
pub(super) fn key_picker(ui: &mut egui::Ui, id: &str, size: f32, key: &mut SingKey) {
    for s in SingScale::ALL {
        ui.selectable_value(&mut key.scale, s, RichText::new(s.label()).size(size)).on_hover_text(s.hint());
    }
    if matches!(key.scale, SingScale::Major | SingScale::Minor) {
        let shown = RichText::new(key.tonic.label()).size(size);
        let r = egui::ComboBox::from_id_salt(("sing-key", id)).width(56.0).selected_text(shown).show_ui(ui, |ui| {
            for t in Tonic::ALL {
                ui.selectable_value(&mut key.tonic, t, t.label());
            }
        });
        r.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, "Key note"));
    }
}

/// The meter Sing accents: off or beats a bar, and the beat's tempo while one is chosen.
pub(super) fn meter_picker(ui: &mut egui::Ui, size: f32, meter: &mut SingMeter) {
    for b in settings::SING_METER_BEATS {
        let label = if b == 0 { "Off".to_string() } else { b.to_string() };
        let hint = if b == 0 { "No accent".to_string() } else { format!("{b} beats a bar, the first note sung on beat 1") };
        ui.selectable_value(&mut meter.beats, b, RichText::new(label).size(size)).on_hover_text(hint);
    }
    if meter.on() {
        let (lo, hi) = settings::SING_METER_BPM;
        ui.add(egui::DragValue::new(&mut meter.bpm).range(lo..=hi).suffix(" bpm")).on_hover_text("The beat's tempo");
    }
}

/// One permission for local clients: its title with ON or OFF, what it lets them do, and a button that
/// stops it at once or asks for a second click before it allows it. `words` are the title, the details
/// and the buttons that allow, confirm and stop. After a press: whether it now asks to be confirmed.
fn permission_switch(ui: &mut egui::Ui, permission: &Permission, pending: bool, words: [&str; 5]) -> Option<bool> {
    let [title, details, allow, confirm, stop] = words;
    let mut asks = None;
    ui.group(|ui| {
        let on = permission.allowed();
        ui.strong(format!("{title}   {}", if on { "ON" } else { "OFF" }));
        ui.label(details);
        if on {
            if ui.button(stop).clicked() {
                permission.set_from_window(false);
                tracing::info!("window turned off agent access to {title}");
                asks = Some(false);
            }
        } else if pending {
            ui.label("Allow every local client for this launch?");
            ui.horizontal(|ui| {
                if ui.button("Keep off").clicked() {
                    asks = Some(false);
                }
                if ui.button(confirm).clicked() {
                    permission.set_from_window(true);
                    tracing::info!("window granted agent access to {title}");
                    asks = Some(false);
                }
            });
        } else if ui.button(allow).clicked() {
            asks = Some(true);
        }
    });
    ui.add_space(10.0);
    asks
}

fn call_focus() -> egui::Id { egui::Id::unique("call output requested") }

pub(crate) fn ask_for_call(ctx: &egui::Context) {
    ask_to_open(ctx);
    ctx.data_mut(|d| d.insert_temp(call_focus(), true));
}

fn asked_id() -> egui::Id {
    egui::Id::unique("settings window asked for")
}

fn open_id() -> egui::Id {
    egui::Id::unique("settings window open")
}

// A menu request can arrive in the same pass as a patch shortcut, before show_over.
pub(crate) fn blocks_patch_history(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(open_id()).unwrap_or(false) || d.get_temp::<bool>(asked_id()).is_some())
}

/// The workstation's Settings button was clicked: the window opens later in the same pass
/// ([`SettingsWindow::show_over`]). Left in egui's memory because the window draws outside the app.
pub fn ask_to_open(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(asked_id(), true));
}

/// Tests: whether the window was asked for since the last look.
#[cfg(test)]
pub(crate) fn asked(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(asked_id())).is_some()
}

/// What one listing of the devices gives: the inputs, the outputs, the output macOS uses, and the
/// call driver's state.
type Listed = (Vec<InputDevice>, Vec<OutputDevice>, Option<String>, DriverState);

/// An output and how late it was heard, ms.
type Timed = Result<(String, f32), String>;

struct Timing {
    output: String,
    answer: Mutex<Receiver<Timed>>,
    stop: StopTiming,
    stopping: bool,
}

/// The Settings window, drawn by [`WithSettings`].
pub struct SettingsWindow {
    home: Arc<SettingsHome>,
    engine: Arc<Engine>,
    open: bool,
    view: View,
    /// Done or the close button was clicked. Stay open through the last queued save.
    close_asked: bool,
    /// The file as the controls were filled from it, or as the last save left it.
    base: Settings,
    /// What the controls show.
    draft: Settings,
    /// The microphone that ran when last looked at ([`SettingsWindow::follow_mic`]).
    mic_seen: Option<AudioInput>,
    /// The last draft a save was tried for, so a refused value is not tried again every frame.
    tried: Option<Settings>,
    presets_text: String,
    agent_input_text: String,
    agent_input_picker: Option<Mutex<Receiver<PathBuf>>>,
    resolved_input: Option<PathBuf>,
    input_error: Option<String>,
    retry_error: Option<String>,
    save_dirs_text: String,
    devices: Option<Vec<InputDevice>>,
    /// The output devices the call output may play to.
    outputs: Option<Vec<OutputDevice>>,
    /// The output macOS uses, at the last listing.
    macos_output: Option<String>,
    /// How late the loop's output is heard, being measured.
    timing: Option<Timing>,
    /// Whether the PS-3300 Call driver was ready at the last listing.
    driver: Option<DriverState>,
    /// The call output's voice mix and level while a slider is dragged; saved when it is let go.
    call_levels: Option<(f32, f32)>,
    // A plugin is shared between threads, so each receiver sits behind a lock.
    listing: Option<Mutex<Receiver<Listed>>>,
    saving: Option<Mutex<Receiver<Result<Changed, String>>>>,
    /// What the last save did, kept until the next: (fine, words).
    said: Option<(bool, String)>,
}

impl SettingsWindow {
    /// The window over `home`'s file, acting on `engine`; `open_now` opens it at once.
    pub fn new(home: Arc<SettingsHome>, engine: Arc<Engine>, open_now: bool) -> Self {
        let base = home.saved();
        let mut w = Self {
            presets_text: String::new(),
            agent_input_text: String::new(),
            agent_input_picker: None,
            resolved_input: None,
            input_error: None,
            retry_error: None,
            save_dirs_text: String::new(),
            draft: base.clone(),
            base,
            home,
            engine,
            open: false,
            view: View::All,
            close_asked: false,
            mic_seen: None,
            tried: None,
            devices: None,
            outputs: None,
            macos_output: None,
            timing: None,
            driver: None,
            call_levels: None,
            listing: None,
            saving: None,
            said: None,
        };
        if open_now {
            w.show();
        }
        w
    }

    /// The window at a launch: open on the setup page when there was no settings file, else closed.
    pub fn at_launch(home: Arc<SettingsHome>, engine: Arc<Engine>) -> Self {
        let first = !home.found_at_launch();
        let mut w = Self::new(home, engine, first);
        if first {
            w.view = View::Setup;
        }
        w
    }

    /// Open the window, filled from the file as it is now, and list the input devices again.
    pub fn show(&mut self) {
        self.retry_error = None;
        self.clear_input_draft();
        self.base = self.home.saved();
        self.draft = self.base.clone();
        self.mic_seen = self.home.running().mic_input;
        self.tried = None;
        self.presets_text = self.draft.presets_dir.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        self.save_dirs_text = self.draft.save_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("; ");
        self.list_devices();
        self.view = View::All;
        self.open = true;
    }

    /// List the input and output devices on a thread of its own: the system can take a moment to
    /// answer.
    fn list_devices(&mut self) {
        let (tx, rx) = mpsc::channel();
        let home = self.home.clone();
        let spawned = std::thread::Builder::new().name("ps3300-settings-devices".into()).spawn(move || {
            let outputs = home.output_devices();
            let driver = call::driver_state(home.driver_installed(), &outputs);
            let _ = tx.send((home.devices(), outputs, home.default_output(), driver));
        });
        match spawned {
            Ok(_) => self.listing = Some(Mutex::new(rx)),
            Err(e) => tracing::warn!("settings: cannot list the audio inputs ({e})"),
        }
    }

    /// Pick up a finished listing or save.
    fn poll(&mut self) {
        if let Some(rx) = &self.listing {
            let got = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
            match got {
                Ok((inputs, outputs, macos, driver)) => {
                    self.devices = Some(inputs);
                    self.outputs = Some(outputs);
                    self.macos_output = macos;
                    self.driver = Some(driver);
                    self.listing = None;
                }
                Err(TryRecvError::Disconnected) => self.listing = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(timing) = &self.timing {
            let got = timing.answer.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
            if !matches!(got, Err(TryRecvError::Empty)) {
                self.timing = None;
                self.said = Some(match got {
                    Ok(Ok((output, ms))) => (true, format!("{output} is heard {ms} ms late, and the loop plays that much ahead.")),
                    Ok(Err(e)) => (false, format!("Not timed: {e}")),
                    Err(_) => (false, "Not timed: the measurement stopped before it finished".into()),
                });
            }
        }
        if let Some(rx) = &self.saving {
            let got = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
            let done = match got {
                Ok(r) => Some(r),
                Err(TryRecvError::Disconnected) => Some(Err("the save stopped before it finished".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(r) = done {
                self.saving = None;
                self.said = Some(match r {
                    Ok(c) => {
                        // Reapply only edits made since this save started. Other writers may
                        // have changed unrelated keys while a device was opening.
                        self.base = self.home.saved();
                        if let Some(sent) = self.tried.take() {
                            let pending = edits(&sent, &self.draft);
                            self.draft.clone_from(&self.base);
                            pending(&mut self.draft);
                        }
                        outcome(&c)
                    }
                    Err(e) => (false, format!("Not saved: {e}")),
                });
            }
        }
    }

    /// Show a microphone a voice mode opened while this window was open, unless the person is
    /// changing that row.
    fn follow_mic(&mut self) {
        if self.saving.is_some() {
            return;
        }
        let runs = self.home.running().mic_input;
        if runs != self.mic_seen {
            if self.draft.mic_input == self.base.mic_input {
                self.base.mic_input.clone_from(&runs);
                self.draft.mic_input.clone_from(&runs);
            }
            self.mic_seen = runs;
        }
    }

    /// Show what Stage or an agent set while this window was open, echo cancelling and Sing's
    /// chords, unless the person is changing that row.
    fn follow_stage(&mut self) {
        if self.saving.is_some() {
            return;
        }
        let runs = self.home.running();
        if self.draft.echo_cancel == self.base.echo_cancel {
            self.base.echo_cancel = runs.echo_cancel;
            self.draft.echo_cancel = runs.echo_cancel;
        }
        if self.draft.sing_chords == self.base.sing_chords {
            self.base.sing_chords = runs.sing_chords;
            self.draft.sing_chords = runs.sing_chords;
        }
        if self.draft.sing_pitch == self.base.sing_pitch {
            self.base.sing_pitch = runs.sing_pitch;
            self.draft.sing_pitch = runs.sing_pitch;
        }
        if self.draft.sing_key == self.base.sing_key {
            self.base.sing_key = runs.sing_key;
            self.draft.sing_key = runs.sing_key;
        }
        if self.draft.sing_meter == self.base.sing_meter {
            self.base.sing_meter = runs.sing_meter;
            self.draft.sing_meter = runs.sing_meter;
        }
        if self.draft.talkbox_panels == self.base.talkbox_panels {
            self.base.talkbox_panels = runs.talkbox_panels;
            self.draft.talkbox_panels = runs.talkbox_panels;
        }
        if self.draft.sloppy == self.base.sloppy {
            self.base.sloppy = runs.sloppy;
            self.draft.sloppy = runs.sloppy;
        }
        // This window has no control for Chirp's character (Stage has the picker), so it only
        // follows it and its save never writes the key.
        if self.draft.stage_character == self.base.stage_character {
            self.base.stage_character.clone_from(&runs.stage_character);
            self.draft.stage_character.clone_from(&runs.stage_character);
        }
        if self.draft.record_mic == self.base.record_mic {
            self.base.record_mic = runs.record_mic;
            self.draft.record_mic = runs.record_mic;
        }
        if self.draft.hear_vocoder == self.base.hear_vocoder {
            self.base.hear_vocoder = runs.hear_vocoder;
            self.draft.hear_vocoder = runs.hear_vocoder;
        }
        if self.draft.vocoder_character == self.base.vocoder_character {
            self.base.vocoder_character = runs.vocoder_character;
            self.draft.vocoder_character = runs.vocoder_character;
        }
        if self.draft.vocoder_mix == self.base.vocoder_mix {
            self.base.vocoder_mix = runs.vocoder_mix;
            self.draft.vocoder_mix = runs.vocoder_mix;
        }
        if self.draft.vocoder_voices == self.base.vocoder_voices {
            self.base.vocoder_voices.clone_from(&runs.vocoder_voices);
            self.draft.vocoder_voices.clone_from(&runs.vocoder_voices);
        }
        if self.draft.loop_level_db == self.base.loop_level_db {
            self.base.loop_level_db = runs.loop_level_db;
            self.draft.loop_level_db = runs.loop_level_db;
        }
        if self.draft.output_delays_ms == self.base.output_delays_ms {
            self.base.output_delays_ms.clone_from(&runs.output_delays_ms);
            self.draft.output_delays_ms.clone_from(&runs.output_delays_ms);
        }
        if self.draft.vocoder_output == self.base.vocoder_output {
            self.base.vocoder_output.clone_from(&runs.vocoder_output);
            self.draft.vocoder_output.clone_from(&runs.vocoder_output);
        }
    }

    /// Save the keys the person changed, once per draft, on a thread of its own.
    fn save_if_changed(&mut self) {
        if self.saving.is_some() || self.tried.as_ref() == Some(&self.draft) {
            return;
        }
        let unchanged = self.draft == self.base;
        if unchanged && (!self.close_asked || self.home.path().is_file()) {
            if self.tried.take().is_some() {
                self.said = None;
            }
            return;
        }
        self.tried = Some(self.draft.clone());
        let edit = edits(&self.base, &self.draft);
        let (tx, rx) = mpsc::channel();
        let (home, engine) = (self.home.clone(), self.engine.clone());
        let spawned = std::thread::Builder::new().name("ps3300-settings-save".into()).spawn(move || {
            let result = if unchanged {
                // First launch with no edits. The same worker reports a failed initial write.
                home.keep_file().and_then(|_| {
                    if home.path().is_file() { Ok(Changed::default()) } else { Err("Could not create the settings file.".into()) }
                })
            } else {
                home.change(&engine, "the window", edit)
            };
            let _ = tx.send(result);
        });
        match spawned {
            Ok(_) => self.saving = Some(Mutex::new(rx)),
            Err(e) => self.said = Some((false, format!("Not saved: no thread to save on ({e})"))),
        }
    }

    /// How late the output in use is heard, set by hand or timed with the microphone.
    fn delay_controls(&mut self, ui: &mut egui::Ui, outputs: Option<&[OutputDevice]>) {
        if let Some(timing) = &mut self.timing {
            if ui.add_enabled(!timing.stopping, egui::Button::new("Cancel timing")).clicked() {
                timing.stop.cancel();
                timing.stopping = true;
            }
            let label = if timing.stopping { "Stopping" } else { "Timing" };
            ui.add(egui::Label::new(format!("{label} {}", timing.output)).truncate()).on_hover_text(&timing.output);
            return;
        }
        let picked = self.draft.vocoder_output.clone().filter(|d| outputs.is_some_and(|l| l.iter().any(|o| o.name == *d)));
        let Some(output) = picked.or_else(|| self.macos_output.clone()) else { return };
        let was = self.draft.output_delays_ms.get(&output).copied().unwrap_or(0.0);
        let mut ms = was;
        let named = ui.label("Heard late by").on_hover_text(format!("How long after the loop's sound goes to {output} it comes out. The loop plays that much ahead")).id;
        ui.add(egui::DragValue::new(&mut ms).range(0.0..=settings::MAX_OUTPUT_DELAY_MS)
            .speed(0.5).fixed_decimals(1).suffix(" ms").custom_parser(edited_number(format!("{was:.1}")))).labelled_by(named);
        if ms != was {
            match ms {
                0.0 => self.draft.output_delays_ms.remove(&output),
                ms => self.draft.output_delays_ms.insert(output.clone(), ms),
            };
        }
        // What is picked has to be saved first: the clicks play on the output that runs.
        let free = self.saving.is_none() && self.draft == self.base;
        let tip = "Select a live microphone first. Place it near the speaker or headphones to measure six soft clicks";
        if ui.add_enabled(free, egui::Button::new("Time it")).on_hover_text(tip).clicked() {
            let (tx, rx) = mpsc::channel();
            let desk = LoopDesk::new(self.engine.clone(), self.home.hub().clone());
            let started = desk.begin_timing(Some(output.clone())).and_then(|request| {
                let stop = request.stop_handle();
                std::thread::Builder::new().name("ps3300-time-output".into())
                    .spawn(move || tx.send(request.run("the window")))
                    .map_err(|e| e.to_string())?;
                Ok(Timing { output, answer: Mutex::new(rx), stop, stopping: false })
            });
            match started {
                Ok(timing) => {
                    self.said = None;
                    self.timing = Some(timing);
                }
                Err(e) => {
                    tracing::warn!("Time it could not start: {e}");
                    self.said = Some((false, format!("Not timed: {e}")));
                }
            }
        }
    }

    fn history_hint(&self, ui: &mut egui::Ui) {
        if self.engine.read(|s| s.history.can_undo() || s.history.can_redo()) {
            ui.label("Close this window to undo or redo patch edits.");
        }
    }

    fn clear_input_draft(&mut self) {
        self.agent_input_picker = None;
        self.agent_input_text.clear();
        self.resolved_input = None;
        self.input_error = None;
    }

    /// Never convert a cancelled dialog or a late result into permission.
    fn poll_input_folder(&mut self) {
        let Some(rx) = &self.agent_input_picker else { return };
        let result = rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
        match result {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
            Ok(path) => {
                self.clear_input_draft();
                match path.into_os_string().into_string() {
                    Ok(text) => {
                        self.agent_input_text = text;
                        self.input_error = None;
                    }
                    Err(_) => self.input_error = Some("Choose a folder whose name can be displayed.".into()),
                }
            }
        }
        self.agent_input_picker = None;
    }

    fn active_input_folder(&mut self, ui: &mut egui::Ui, folder: &std::path::Path) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Input folder on until quit");
            if ui.button("Remove input access").on_hover_text("Stop new requests for files in this folder.").clicked() {
                let _ = self.home.hub().set_agent_input_from_window(None);
                self.clear_input_draft();
            }
        });
        ui.add(egui::Label::new(folder.display().to_string()).wrap());
    }

    fn input_folder(&mut self, ui: &mut egui::Ui) {
        self.poll_input_folder();
        ui.group(|ui| {
            ui.strong("WAV and MIDI input folder");
            ui.label("All local MCP clients can read WAV and MIDI files in an allowed folder and its subfolders. Use a dedicated folder.");
            ui.label("Folder access starts off. It lasts until you remove access or quit. Both microphone permissions stay separate.");
            if let Some(folder) = self.home.hub().agent_input_folder() {
                self.active_input_folder(ui, &folder);
                return;
            }
            let idle = self.agent_input_picker.is_none();
            if pick_file::HAS_DIALOG {
                // Let macOS see the player's selection before we resolve a protected path.
                // The panel supplies the draft. Only the separate button below can grant access.
                let choose = if self.agent_input_text.is_empty() { "Choose folder…" } else { "Change folder…" };
                if ui.add_enabled(idle, egui::Button::new(choose)).clicked() {
                    self.agent_input_picker = pick_file::input_folder(ui.ctx()).map(Mutex::new);
                    if self.agent_input_picker.is_none() {
                        self.input_error = Some("Could not open the folder picker. Try again.".into());
                    }
                }
                ui.label("To paste a path, press Shift-Command-G in the folder picker.");
            } else {
                let label = ui.label("Full folder path").id;
                let field = egui::TextEdit::singleline(&mut self.agent_input_text).desired_width(CONTROL_WIDTH);
                if ui.add_enabled(idle, field).labelled_by(label).changed() {
                    self.resolved_input = None;
                    self.input_error = None;
                }
            }
            // Show the entire selection, including long paths, before approval.
            if !self.agent_input_text.is_empty() {
                ui.add(egui::Label::new(self.agent_input_text.as_str()).wrap());
            }
            let action = if let Some(folder) = &self.resolved_input {
                ui.strong("Check the actual folder before allowing access");
                ui.add(egui::Label::new(folder.display().to_string()).wrap());
                "Allow resolved folder"
            } else {
                "Allow input folder"
            };
            let ready = self.agent_input_picker.is_none() && !self.agent_input_text.is_empty();
            if ui.add_enabled(ready, egui::Button::new(action)).clicked() {
                let path = std::path::Path::new(&self.agent_input_text);
                let reviewed = self.resolved_input.as_deref().unwrap_or(path);
                match self.home.hub().allow_reviewed_input_folder(path, reviewed) {
                    Ok(preview) => {
                        self.resolved_input = preview;
                        self.input_error = None;
                    }
                    Err(why) => {
                        self.resolved_input = None;
                        self.input_error = Some(why);
                    }
                }
            }
            if let Some(why) = &self.input_error {
                ui.colored_label(ui.visuals().warn_fg_color, why);
            }
        });
        if ui.button("Back to Settings").clicked() {
            self.clear_input_draft();
            self.view = View::All;
        }
    }

    fn microphone_access(&mut self, ui: &mut egui::Ui, pending: Option<MicAction>) {
        ui.heading("Microphone access for local assistants");
        ui.label("These permissions apply to every local MCP client until you turn them off or quit. Both start off each time you open the app.");
        ui.label("Recording a take yourself does not give clients permission.");
        ui.add_space(12.0);
        let hub = self.home.hub();
        for (action, permission, title, details, allow, confirm, stop) in [
            (MicAction::Record, &hub.agent_record_mic, "Record live audio",
             "Clients can save the microphone, including the last minute, follow it live in a voice mode, and record additional input channels.",
             "Allow recording", "Confirm recording", "Stop recording access"),
            (MicAction::Read, &hub.agent_read_mic, "Read saved takes",
             "Clients can retrieve microphone recordings, analyses and older takes whose source is unknown.",
             "Allow saved takes", "Confirm saved takes", "Stop saved take access"),
        ] {
            if let Some(asked) = permission_switch(ui, permission, pending == Some(action), [title, details, allow, confirm, stop]) {
                self.view = View::Permissions(asked.then_some(action));
            }
        }
        self.input_folder(ui);
    }

    /// The switch write_program_slot waits for ([`ps3300_audio::AudioHub::agent_write_programs`]).
    fn program_access(&mut self, ui: &mut egui::Ui, pending: bool) {
        ui.heading("Stored programs for local assistants");
        ui.label("This permission applies to every local MCP client until you turn it off or quit. It starts off each time you open the app.");
        ui.label("WRITE in this window works without it.");
        ui.add_space(12.0);
        let words = [
            "Overwrite stored programs",
            "Clients can replace any program stored in the synth with the sound in this window. The old program is first saved as a file in the backups folder.",
            ALLOW_PROGRAM_WRITES, "Confirm program writes", "Stop program writes",
        ];
        if let Some(asked) = permission_switch(ui, &self.home.hub().agent_write_programs, pending, words) {
            self.view = View::Programs(asked);
        }
        if ui.button("Back to Settings").clicked() {
            self.view = View::All;
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let flagged: Vec<&str> = self.home.flagged().to_vec();
        if let Some((fine, words)) = &self.said {
            let color = if *fine { ui.visuals().text_color() } else { ui.visuals().warn_fg_color };
            ui.label(RichText::new(words).color(color));
            ui.add_space(4.0);
        }
        let status = self.engine.status();
        ui.horizontal(|ui| {
            ui.heading("Synth");
            if ui.small_button(SETUP_TITLE).on_hover_text("The five steps of a first launch: synth, MIDI mode, sound, microphone, speakers").clicked() {
                self.view = View::Setup;
            }
            self.history_hint(ui);
        });
        self.retry_hint(ui, &status);
        egui::Grid::new("settings-synth").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
            let label = ui.label("MIDI port").id;
            let shown = self.draft.midi_port.clone().unwrap_or_else(|| "Find the PS-3300 by name".into());
            egui::ComboBox::from_id_salt("settings-midi-port")
                .width(CONTROL_WIDTH)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.draft.midi_port, None, "Find the PS-3300 by name");
                    let mut ports = status.available_ports.clone();
                    if let Some(p) = &self.draft.midi_port
                        && !ports.contains(p)
                    {
                        ports.push(p.clone());
                    }
                    for p in ports {
                        ui.selectable_value(&mut self.draft.midi_port, Some(p.clone()), p);
                    }
                })
                .response
                .labelled_by(label);
            when(ui, Applies::Now, flagged.contains(&"midi_port"));
            ui.end_row();

            let label = ui.label("Global channel").id;
            egui::ComboBox::from_id_salt("settings-global-channel")
                .width(CONTROL_WIDTH)
                .selected_text(format!("Channel {}", self.draft.global_channel))
                .show_ui(ui, |ui| {
                    for ch in 1..=16u8 {
                        ui.selectable_value(&mut self.draft.global_channel, ch, format!("Channel {ch}"));
                    }
                })
                .response
                .labelled_by(label);
            when(ui, Applies::Now, flagged.contains(&"global_channel"));
            ui.end_row();

            ui.label("Multi-channel MIDI");
            ui.horizontal(|ui| {
                for m in MidiMode::ALL {
                    ui.radio_value(&mut self.draft.midi_mode, m, mode_label(m));
                }
            });
            when(ui, Applies::NextLaunch, flagged.contains(&"midi_mode"));
            ui.end_row();

            ui.label("");
            ui.horizontal(|ui| {
                let waiting = !status.midi_enabled && self.engine.midi_refusal().is_some();
                if let Some(why) = waiting.then(|| setup_ui::WAITING.to_owned()).or_else(|| setup_ui::midi_help(&status)) {
                    ui.add_sized([CONTROL_WIDTH, 0.0], egui::Label::new(RichText::new(why).small()).wrap());
                } else {
                    let now = match (status.layout.multi_channel, status.mode_detected) {
                        (true, true) => "Read from the synth: on",
                        (false, true) => "Read from the synth: off",
                        (true, false) => "Not read from the synth yet, so the window assumes on",
                        (false, false) => "Not read from the synth yet, so the window assumes off",
                    };
                    ui.label(RichText::new(now).small());
                }
                if ui.small_button("Detect again").on_hover_text(setup_ui::DETECT_HELP).clicked() {
                    self.retry_midi(&status);
                }
            });
            ui.label("");
            ui.end_row();
        });

        ui.add_space(6.0);
        ui.heading("Audio");
        let devices = self.devices.clone();
        let outputs = self.outputs.clone();
        egui::Grid::new("settings-audio").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
            for (role, label, key) in [(Role::Synth, "Synth audio input", "synth_input"), (Role::Mic, "Microphone", "mic_input")] {
                let named = ui.label(label).id;
                let slot = if role == Role::Synth { &mut self.draft.synth_input } else { &mut self.draft.mic_input };
                ui.vertical(|ui| {
                    let picker = input_picker(ui, named, role, slot, devices.as_deref());
                    meter(ui, &self.home, role);
                    if role == Role::Synth && let Some(says) = choose_synth_input(slot.as_ref(), &self.home.waiting()) {
                        ui.set_max_width(CONTROL_WIDTH + 80.0);
                        if choose_line(ui, &says) {
                            open_list(&picker);
                        }
                    }
                });
                when(ui, Applies::Now, flagged.contains(&key));
                ui.end_row();
            }
            ui.label("Echo cancelling").on_hover_text("Takes the synth, heard from speakers, out of the mic for every Stage mode");
            ui.vertical(|ui| {
                echo_ui::preset_picker(ui, "settings", &mut self.draft.echo_cancel);
                if self.draft.echo_cancel.preset == EchoPreset::Custom {
                    ui.horizontal(|ui| echo_ui::by_hand(ui, "settings", &mut self.draft.echo_cancel));
                }
            });
            when(ui, Applies::Now, false);
            ui.end_row();

            ui.label("Sing chords").on_hover_text("How Sing's chords follow the voice");
            ui.horizontal(|ui| {
                for c in SingChords::ALL {
                    ui.radio_value(&mut self.draft.sing_chords, c, c.label()).on_hover_text(c.hint());
                }
            });
            when(ui, Applies::Now, false);
            ui.end_row();

            ui.label("Sing pitch").on_hover_text("The pitch Sing's chords sound at");
            ui.horizontal(|ui| {
                for p in SingPitch::ALL {
                    ui.radio_value(&mut self.draft.sing_pitch, p, p.label()).on_hover_text(p.hint());
                }
            });
            when(ui, Applies::Now, false);
            ui.end_row();

            ui.label("Sing key").on_hover_text("The key Sing's chords are in");
            ui.horizontal(|ui| key_picker(ui, "settings", 14.0, &mut self.draft.sing_key));
            when(ui, Applies::Now, false);
            ui.end_row();

            ui.label("Sing meter").on_hover_text("Beats a bar and tempo; Sing lifts a note that starts on the downbeat");
            ui.horizontal(|ui| meter_picker(ui, 14.0, &mut self.draft.sing_meter));
            when(ui, Applies::Now, false);
            ui.end_row();

            ui.label("Talkbox panels").on_hover_text("How many panels Talkbox plays the keys held on, on a multi-channel synth");
            ui.horizontal(|ui| {
                for (n, hint) in [(1u8, "LEFT alone"), (2, "LEFT and CENTER"), (3, "All three")] {
                    ui.radio_value(&mut self.draft.talkbox_panels, n, n.to_string()).on_hover_text(hint);
                }
                // Sloppy takes the room this row left empty, so the window is no taller for it.
                ui.separator();
                sloppy_controls(ui, &mut self.draft.sloppy);
            });
            when(ui, Applies::Now, false);
            ui.end_row();

            let named = ui.label("Vocoder and loop output").on_hover_text("Where Stage's Vocoder and the loop are heard. An audio interface is heard sooner than the laptop's speakers").id;
            ui.vertical(|ui| {
                vocoder_output_picker(ui, named, &mut self.draft.vocoder_output, outputs.as_deref());
                ui.horizontal(|ui| self.delay_controls(ui, outputs.as_deref()));
            });
            when(ui, Applies::Now, false);
            ui.end_row();

            let named = ui.label("Call output").on_hover_text("Plays the synth, and your voice under it, to a device Zoom or Meet picks as its microphone").id;
            ui.vertical(|ui| {
                call_picker(ui, named, &mut self.draft.call_output, outputs.as_deref(), &mut self.call_levels);
                if ui.ctx().data_mut(|d| d.remove_temp::<bool>(call_focus())).is_some() {
                    ui.scroll_to_cursor(Some(egui::Align::Center));
                }
                call_status(ui, &self.home);
                call_driver(ui, self.driver);
            });
            when(ui, Applies::Now, flagged.contains(&"call_output"));
            ui.end_row();
        });

        ui.add_space(6.0);
        let folder = self.home.hub().agent_input_folder();
        ui.horizontal_wrapped(|ui| {
            ui.heading("Files and assistants");
            if ui.button("Microphone access").clicked() {
                self.view = View::Permissions(None);
            }
            if ui.button(STORED_PROGRAMS).clicked() {
                self.view = View::Programs(false);
            }
            if folder.is_none() && ui.button("Input folder…").clicked() {
                self.view = View::InputFolder;
            }
            let hub = self.home.hub();
            for (permission, says) in [
                (&hub.agent_record_mic, "Recording access on"),
                (&hub.agent_read_mic, "Saved take access on"),
                (&hub.agent_write_programs, "Program writes on"),
            ] {
                if permission.allowed() {
                    // Whole on the next row where this one has no room for it.
                    ui.add(egui::Label::new(RichText::new(says).strong()).extend());
                }
            }
        });
        if let Some(folder) = folder {
            self.active_input_folder(ui, &folder);
        }
        egui::Grid::new("settings-files").num_columns(3).spacing([12.0, 8.0]).show(ui, |ui| {
            let label = ui.label("Presets folder").id;
            let r = ui.add_sized([CONTROL_WIDTH, 20.0], egui::TextEdit::singleline(&mut self.presets_text).hint_text("The one found at launch")).labelled_by(label);
            if r.lost_focus() {
                let t = self.presets_text.trim();
                self.draft.presets_dir = (!t.is_empty()).then(|| PathBuf::from(t));
            }
            when(ui, Applies::Now, flagged.contains(&"presets_dir"));
            ui.end_row();

            let label = ui.label("Assistant port").id;
            ui.add(egui::DragValue::new(&mut self.draft.mcp_port).range(1024..=65535).clamp_existing_to_range(false)).labelled_by(label);
            when(ui, Applies::NextLaunch, flagged.contains(&"mcp_port"));
            ui.end_row();

            ui.label("Assistant tools");
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.draft.tool_profile, ToolList::All, "All");
                ui.radio_value(&mut self.draft.tool_profile, ToolList::Core, format!("Only the {} basic tools", ps3300_mcp::server::CORE_TOOLS.len()));
            });
            when(ui, Applies::NextLaunch, flagged.contains(&"tool_profile"));
            ui.end_row();

            let label = ui.label("Disk budget").id;
            let mut mb = self.draft.disk_budget_mb.unwrap_or(settings::DEFAULT_DISK_BUDGET_MB);
            if ui.add(egui::DragValue::new(&mut mb).range(64..=1_048_576).clamp_existing_to_range(false).suffix(" MB")).labelled_by(label).changed() {
                self.draft.disk_budget_mb = Some(mb);
            }
            when(ui, Applies::NextLaunch, flagged.contains(&"disk_budget_mb")).on_hover_text("PS3300_DISK_BUDGET_MB wins over this when it is set.");
            ui.end_row();

            let label = ui.label("Save folders").id;
            let r = ui.add_sized([CONTROL_WIDTH, 20.0], egui::TextEdit::singleline(&mut self.save_dirs_text).hint_text("Folders, separated by ;")).labelled_by(label);
            if r.lost_focus() {
                self.draft.save_dirs = self.save_dirs_text.split(';').map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).collect();
            }
            when(ui, Applies::NextLaunch, flagged.contains(&"save_dirs")).on_hover_text("PS3300_SAVE_DIRS wins over these when it is set.");
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label(RichText::new("The speaker saver is never saved: it is on at every launch.").small().weak());
        ui.label(RichText::new("Saved in the workstation's own folder.").small().weak()).on_hover_text(self.home.path().display().to_string());
        if self.saving.is_some() {
            ui.label(RichText::new("Saving...").small());
        }
        ui.add_space(6.0);
        // The release alone: the source it was built from is 40 letters long, and is under the pointer.
        let build = ps3300_mcp::BUILD_VERSION;
        let release = build.split_once('+').map_or(build, |(release, _)| release);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} {release}", ps3300_mcp::APP_NAME)).small()).on_hover_text(format!("Build {build}"));
            ui.label(RichText::new(ps3300_mcp::NOT_KORG).small().weak());
        });
    }
}

impl SettingsWindow {
    /// Open the window on Cmd+, (Ctrl+, off the Mac). Called before the workstation's pass, so the
    /// shortcut is the window's.
    pub fn open_on_shortcut(&mut self, ctx: &egui::Context) {
        let asked = ctx.input_mut(|i| i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Comma)));
        if asked && !self.open {
            self.show();
        }
    }

    /// Pick up a finished listing or save, and draw the window when it is open. Called after the
    /// workstation's pass, so the window lies over it.
    pub fn show_over(&mut self, ctx: &egui::Context) {
        self.poll();
        let asked = ctx.data_mut(|d| d.remove_temp::<bool>(asked_id())).is_some();
        if asked && !self.open {
            self.show();
        }
        if !self.open {
            return;
        }
        if ctx.data(|d| d.get_temp::<bool>(call_focus()).unwrap_or(false)) {
            self.view = View::All;
        }
        self.follow_mic();
        self.follow_stage();
        let ctx = ctx.clone();
        let room = ctx.content_rect().size();
        // A size of its own: a window takes the context's default area size otherwise, which cuts
        // the rows off at about 400 points whatever room there is. Below that height it scrolls.
        let wants = if self.view == View::Setup { setup_ui::HEIGHT } else { WINDOW_SIZE.y };
        let size = Vec2::new(WINDOW_SIZE.x.min(room.x - 40.0), wants.min(room.y - 80.0).max(200.0));
        let mut open = self.open;
        let mut skip_initial_write = false;
        let title = if self.view == View::Setup { SETUP_TITLE } else { TITLE };
        // One id for both pages, so the window stays put as it turns from one to the other.
        egui::Window::new(title)
            .id(egui::Id::unique("settings-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(size)
            .show(&ctx, |ui| {
                if self.saving.is_some() && self.close_asked {
                    ui.label("Saving changes before closing…");
                } else if self.saving.is_none() && self.tried.is_some() {
                    ui.horizontal(|ui| {
                        if ui.button("Retry save").clicked() {
                            self.tried = None;
                            self.close_asked = self.draft == self.base;
                        }
                        if self.draft == self.base && self.tried.as_ref() == Some(&self.draft) {
                            skip_initial_write = ui.button("Close without saving")
                                .on_hover_text("Set up will open again next time.").clicked();
                        }
                        if self.draft != self.base && ui.button("Revert unsaved edits").clicked() {
                            let view = self.view;
                            self.show();
                            self.view = view;
                            self.said = None;
                        }
                    });
                }
                egui::ScrollArea::vertical().auto_shrink([false, false]).max_height(size.y).show(ui, |ui| match self.view {
                    View::Setup => self.setup(ui),
                    View::All => self.contents(ui),
                    View::Permissions(pending) => self.microphone_access(ui, pending),
                    View::Programs(pending) => self.program_access(ui, pending),
                    View::InputFolder => self.input_folder(ui),
                });
            });
        self.close_asked |= !open || skip_initial_write;
        if let Some(timing) = &mut self.timing
            && (self.close_asked || self.draft.vocoder_output != self.base.vocoder_output
                || self.draft.synth_input != self.base.synth_input || self.draft.mic_input != self.base.mic_input)
        {
            timing.stop.cancel();
            timing.stopping = true;
        }
        if skip_initial_write && self.draft == self.base {
            self.tried = None;
            self.said = None;
        } else {
            self.save_if_changed();
        }
        if self.close_asked && self.saving.is_none() {
            self.close_asked = false;
            self.open = self.tried.is_some() || self.draft != self.base;
        }
        if !self.open || !matches!(self.view, View::Permissions(_) | View::InputFolder) {
            self.agent_input_picker = None;
        }
        ctx.request_repaint_after(METER_REDRAW);
    }
}

/// An app with the Settings window over it: the shortcut is read before the app's pass and the
/// window drawn after it. Every other call goes to the app as it is.
pub struct WithSettings<A> {
    app: A,
    settings: SettingsWindow,
}

impl<A> WithSettings<A> {
    pub fn new(app: A, settings: SettingsWindow) -> Self {
        Self { app, settings }
    }
}

impl<A: eframe::App> eframe::App for WithSettings<A> {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.settings.open_on_shortcut(&ctx);
        let open = self.settings.open;
        ctx.data_mut(|d| d.insert_temp(open_id(), open));
        self.app.ui(ui, frame);
        self.settings.show_over(&ctx);
        if self.settings.open != open {
            ctx.data_mut(|d| d.insert_temp(open_id(), self.settings.open));
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }

    fn auto_save_interval(&self) -> Duration {
        self.app.auto_save_interval()
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn persist_egui_memory(&self) -> bool {
        self.app.persist_egui_memory()
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw_input);
    }
}

/// The edit that lays the keys changed from `base` to `draft` onto the file, and nothing else.
pub fn edits(base: &Settings, draft: &Settings) -> impl FnOnce(&mut Settings) + Send + 'static + use<> {
    let (b, d) = (serde_json::json!(base), serde_json::json!(draft));
    let changed: Vec<&'static str> = settings::FIELDS.iter().map(|f| f.key).filter(|k| b.get(k) != d.get(k)).collect();
    let old_delays = base.output_delays_ms.clone();
    let old_call = base.call_output.clone();
    let draft = draft.clone();
    move |s: &mut Settings| {
        for key in changed {
            match key {
                "midi_port" => s.midi_port.clone_from(&draft.midi_port),
                "global_channel" => s.global_channel = draft.global_channel,
                "midi_mode" => s.midi_mode = draft.midi_mode,
                "synth_input" => s.synth_input.clone_from(&draft.synth_input),
                "mic_input" => s.mic_input.clone_from(&draft.mic_input),
                "echo_cancel" => s.echo_cancel = draft.echo_cancel,
                "sing_chords" => s.sing_chords = draft.sing_chords,
                "sing_pitch" => s.sing_pitch = draft.sing_pitch,
                "sing_key" => s.sing_key = draft.sing_key,
                "sing_meter" => s.sing_meter = draft.sing_meter,
                "talkbox_panels" => s.talkbox_panels = draft.talkbox_panels,
                "sloppy" => s.sloppy = draft.sloppy,
                "stage_character" => s.stage_character.clone_from(&draft.stage_character),
                "record_mic" => s.record_mic = draft.record_mic,
                "hear_vocoder" => s.hear_vocoder = draft.hear_vocoder,
                "vocoder_output" => s.vocoder_output.clone_from(&draft.vocoder_output),
                "loop_level_db" => s.loop_level_db = draft.loop_level_db,
                "output_delays_ms" => merge_delays(&old_delays, &draft.output_delays_ms, &mut s.output_delays_ms),
                "vocoder_character" => s.vocoder_character = draft.vocoder_character,
                "vocoder_mix" => s.vocoder_mix = draft.vocoder_mix,
                "vocoder_voices" => s.vocoder_voices.clone_from(&draft.vocoder_voices),
                "call_output" => merge_call(&old_call, &draft.call_output, &mut s.call_output),
                "presets_dir" => s.presets_dir.clone_from(&draft.presets_dir),
                "mcp_port" => s.mcp_port = draft.mcp_port,
                "tool_profile" => s.tool_profile = draft.tool_profile,
                "disk_budget_mb" => s.disk_budget_mb = draft.disk_budget_mb,
                "save_dirs" => s.save_dirs.clone_from(&draft.save_dirs),
                _ => {}
            }
        }
    }
}

// An agent or the private check can change the mix while Settings is open.
// Editing a level must not re-enable Call or restore a previous destination.
fn merge_call(base: &CallOutput, draft: &CallOutput, latest: &mut CallOutput) {
    if draft.on != base.on {
        latest.on = draft.on;
    }
    if draft.device != base.device {
        latest.device.clone_from(&draft.device);
    }
    if draft.voice_mix != base.voice_mix {
        latest.voice_mix = draft.voice_mix;
    }
    if draft.level != base.level {
        latest.level = draft.level;
    }
}

type Delays = std::collections::BTreeMap<String, f32>;

fn merge_delays(base: &Delays, draft: &Delays, latest: &mut Delays) {
    for name in base.keys().filter(|name| !draft.contains_key(*name)) {
        latest.remove(name);
    }
    for (name, ms) in draft {
        if base.get(name) != Some(ms) {
            latest.insert(name.clone(), *ms);
        }
    }
}

/// Sloppy for every Stage mode, as Stage's SLOPPY box has it: a tick box, and the amount from 0 to
/// 100%. The amount is never locked, and moving it turns Sloppy on.
fn sloppy_controls(ui: &mut egui::Ui, sloppy: &mut Sloppy) {
    ui.checkbox(&mut sloppy.on, "Sloppy").on_hover_text(
        "Off, every Stage mode plays exact. On, each key press comes out a little different and the knobs a mode moves drift",
    );
    let was = sloppy.amount_pct;
    ui.add(egui::Slider::new(&mut sloppy.amount_pct, 0..=100).suffix("%")).on_hover_text("Sloppy amount. Moving it turns Sloppy on");
    if sloppy.amount_pct != was {
        sloppy.on = true;
    }
}

/// The words a finished save leaves at the top of the window.
fn outcome(c: &Changed) -> (bool, String) {
    if c.saved.is_empty() {
        return (true, "Nothing to save.".into());
    }
    let mut fine = true;
    let mut parts = Vec::new();
    for (key, r) in &c.applied {
        let label = settings::field(key).map_or(*key, |f| f.label);
        match r {
            Ok(what) => parts.push(format!("{label}: {what}.")),
            Err(why) => {
                fine = false;
                parts.push(format!("{label} saved, but not in use now: {why}."));
            }
        }
    }
    if !c.next_launch.is_empty() {
        let labels: Vec<&str> = c.next_launch.iter().map(|k| settings::field(k).map_or(*k, |f| f.label)).collect();
        parts.push(format!("{} saved for the next launch.", labels.join(", ")));
    }
    (fine, parts.join(" "))
}

fn mode_label(m: MidiMode) -> &'static str {
    match m {
        MidiMode::Detect => "Read from the synth",
        MidiMode::Multi => "On",
        MidiMode::Single => "Off",
    }
}

/// The note on when a row's change applies, and whether a launch flag holds it for this run.
fn when(ui: &mut egui::Ui, applies: Applies, flagged: bool) -> egui::Response {
    let text = match (applies, flagged) {
        (_, true) => "set at launch for this run",
        (Applies::Now, false) => "applies now",
        (Applies::NextLaunch, false) => "applies at next launch",
    };
    ui.label(RichText::new(text).small().weak())
}

/// What to do while the synth input is left to the app and the interface it looks for is not there:
/// most interfaces have another name, and waiting would then never end.
fn choose_synth_input(slot: Option<&AudioInput>, waiting: &[ps3300_mcp::settings_tools::inputs::Waiting]) -> Option<String> {
    slot.filter(|i| i.device.is_none())?;
    let w = waiting.iter().find(|w| w.input == Role::Synth.name())?;
    Some(format!("Choose the input your synth is plugged into. Automatic waits for {}: {}.", w.device, w.why))
}

/// The line of [`choose_synth_input`], with what to do underlined. True when it was clicked: the list of
/// inputs then opens ([`open_list`]).
fn choose_line(ui: &mut egui::Ui, says: &str) -> bool {
    let (what, why) = says.split_at(says.find(". ").map_or(says.len(), |i| i + 1));
    let (color, font) = (ui.visuals().strong_text_color(), egui::TextStyle::Body.resolve(ui.style()));
    let mut job = egui::text::LayoutJob::default();
    job.append(what, 0.0, egui::TextFormat { font_id: font.clone(), color, underline: egui::Stroke::new(1.0, color), ..Default::default() });
    job.append(why, 0.0, egui::TextFormat { font_id: font, color, ..Default::default() });
    ui.scope(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.add(egui::Link::new(job)).on_hover_text("Opens the list of inputs").clicked()
    })
    .inner
}

/// Open the list of the combo box `picker`, from the next frame on. egui keeps a combo box's list under
/// its button's id with "popup" (`ComboBox::widget_to_popup_id`, egui 0.38).
fn open_list(picker: &egui::Response) {
    egui::Popup::open_id(&picker.ctx, picker.id.with("popup"));
}

/// A device and channel picker for one input, with Off, named by the label `named`. A name too long for
/// it is cut there and whole under the pointer. Returns the picker.
fn input_picker(ui: &mut egui::Ui, named: egui::Id, role: Role, slot: &mut Option<AudioInput>, devices: Option<&[InputDevice]>) -> egui::Response {
    let default_name = if role == Role::Synth { "Automatic (microAUDIO)" } else { "System input (default)" };
    let shown = match slot {
        None => "Off".to_string(),
        Some(AudioInput { device: None, .. }) => default_name.to_string(),
        Some(AudioInput { device: Some(d), .. }) => d.clone(),
    };
    ui.horizontal(|ui| {
        let mut pick: Option<Option<Option<String>>> = None;
        // A combo box cuts its text at the room it has, and its own width is the least it takes.
        let mut picker = ui.scope(|ui| {
            ui.set_max_width(PICKER_WIDTH);
            egui::ComboBox::from_id_salt(("settings-input", role.name()))
                .width(PICKER_WIDTH)
                .truncate()
                .selected_text(shown.as_str())
                .show_ui(ui, |ui| {
                    if ui.selectable_label(slot.is_none(), "Off").clicked() {
                        pick = Some(None);
                    }
                    if ui.selectable_label(slot.as_ref().is_some_and(|i| i.device.is_none()), default_name).clicked() {
                        pick = Some(Some(None));
                    }
                    match devices {
                        None => {
                            ui.label("Listing inputs...");
                        }
                        Some(list) => {
                            for d in list {
                                let chosen = slot.as_ref().and_then(|i| i.device.as_deref()) == Some(d.name.as_str());
                                if ui.selectable_label(chosen, format!("{} ({} ch)", d.name, d.channels)).clicked() {
                                    pick = Some(Some(Some(d.name.clone())));
                                }
                            }
                        }
                    }
                })
                .response
        })
        .inner
        .labelled_by(named);
        if slot.as_ref().is_some_and(|i| i.device.is_some()) {
            picker = picker.on_hover_text(shown);
        }
        let picked = pick.is_some();
        match pick {
            Some(None) => *slot = None,
            Some(Some(device)) => {
                let channel = slot.as_ref().map_or(1, |i| i.channel);
                *slot = Some(AudioInput { device, channel });
            }
            None => {}
        }
        if let Some(input) = slot {
            let max = input
                .device
                .as_deref()
                .and_then(|name| devices?.iter().find(|d| d.name == name))
                .map_or(settings::MAX_INPUT_CHANNEL, |d| d.channels.clamp(1, settings::MAX_INPUT_CHANNEL));
            // A fresh device listing can temporarily advertise fewer channels.
            ui.add(egui::DragValue::new(&mut input.channel).range(1..=max).clamp_existing_to_range(picked).prefix("ch ")).labelled_by(named);
        }
        picker
    })
    .inner
}

// A numeric box parses its displayed text on focus loss, even without typing.
// Keep the original precision when that text didn't change.
fn edited_number(display: String) -> impl Fn(&str) -> Option<f64> {
    move |text| {
        if text == display {
            return None;
        }
        let clean = text.replace(char::is_whitespace, "").replace('−', "-");
        clean.parse::<f64>().ok().filter(|v| v.is_finite())
    }
}

fn call_slider(value: &mut f32) -> egui::Slider<'_> {
    // Even a small positive mic mix must not be displayed as silent.
    let display = |v: f64| if v > 0. && v < 0.005 { "<0.01".into() } else { format!("{v:.2}") };
    let parse = edited_number(display(f64::from(*value)));
    egui::Slider::new(value, 0.0..=1.0)
        .clamping(egui::SliderClamping::Edits)
        .fixed_decimals(2)
        .custom_formatter(move |v, _| display(v))
        .custom_parser(parse)
}

/// The call output's controls, named by the label `named`: on or off, the output device, and the
/// voice mix and level. A slider's value is kept in `dragging` while it moves and goes into the
/// setting when it is let go, so one drag is one save.
fn call_picker(ui: &mut egui::Ui, named: egui::Id, c: &mut CallOutput, outputs: Option<&[OutputDevice]>, dragging: &mut Option<(f32, f32)>) {
    let default_name = format!("{} (default)", call::DEFAULT_DEVICE);
    ui.horizontal(|ui| {
        ui.checkbox(&mut c.on, "On").labelled_by(named);
        let shown = c.device.clone().unwrap_or_else(|| default_name.clone());
        egui::ComboBox::from_id_salt("settings-call-output")
            .width(CONTROL_WIDTH - 70.0)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut c.device, None, default_name.as_str());
                match outputs {
                    None => {
                        ui.label("Listing outputs...");
                    }
                    Some(list) => {
                        for d in list {
                            ui.selectable_value(&mut c.device, Some(d.name.clone()), format!("{} ({} ch)", d.name, d.channels));
                        }
                    }
                }
            })
            .response
            .labelled_by(named);
    });
    let mut lv = dragging.unwrap_or((c.voice_mix, c.level));
    let (voice, level) = ui
        .horizontal(|ui| {
            let voice = ui.add(call_slider(&mut lv.0).text("voice")).on_hover_text("How much of the microphone goes under the synth");
            let level = ui.add(call_slider(&mut lv.1).text("level")).on_hover_text("The gain on the whole output");
            (voice, level)
        })
        .inner;
    if voice.dragged() || level.dragged() {
        *dragging = Some(lv);
    } else if voice.changed() || level.changed() || dragging.is_some() {
        (c.voice_mix, c.level) = lv;
        *dragging = None;
    }
}

/// The output Vocoder plays on: the one macOS uses, or a named one. PS-3300 Call is not offered:
/// a call has the words already.
fn vocoder_output_picker(ui: &mut egui::Ui, named: egui::Id, set: &mut Option<String>, outputs: Option<&[OutputDevice]>) {
    let macos = "The one macOS uses";
    let shown = set.clone().unwrap_or_else(|| macos.into());
    egui::ComboBox::from_id_salt("settings-vocoder-output")
        .width(CONTROL_WIDTH)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            ui.selectable_value(set, None, macos);
            match outputs {
                None => {
                    ui.label("Listing outputs...");
                }
                Some(list) => {
                    for d in list.iter().filter(|d| !d.name.contains(call::DEFAULT_DEVICE)) {
                        ui.selectable_value(set, Some(d.name.clone()), &d.name);
                    }
                }
            }
        })
        .response
        .labelled_by(named);
}

/// What the call output does now: where it plays and how far behind the synth input, or why it
/// stopped.
fn call_status(ui: &mut egui::Ui, home: &SettingsHome) {
    let s = home.hub().call_status();
    if s.private { ui.label("Private · Unmute in Start here / Transform / Private call check"); return; }
    let warn = ui.visuals().warn_fg_color;
    match (&s.device, &s.problem) {
        (Some(device), _) => {
            let mut words = if s.live && s.last_buffer_muted {
                format!("{device} is waiting for fresh audio")
            } else if s.live {
                format!("Playing to {device}, {:.1} ms behind the synth input", s.buffered_ms)
            } else {
                format!("{device} has asked for no audio lately")
            };
            if s.underruns > 0 {
                words.push_str(&format!(", {} gaps", s.underruns));
            }
            if s.limited > 0 {
                words.push_str(&format!(", too loud {} times (lower level or voice)", s.limited));
            }
            ui.label(RichText::new(words).small());
            if s.voice_mix > 0.0
                && let Some(note) = &s.voice_note
            {
                ui.label(RichText::new(format!("Voice not mixed: {note}")).small().color(warn));
            }
        }
        (None, Some(why)) => {
            ui.label(RichText::new(why).small().color(warn));
        }
        (None, None) => {}
    }
}

/// Offer a first install only when the app carries the driver and the destination is free.
/// The player reviews and runs the command in Terminal. The app never runs it.
fn call_driver(ui: &mut egui::Ui, driver: Option<DriverState>) {
    let carried = ps3300_core::paths::app_resource(call::DRIVER_BUNDLE).filter(|p| p.is_dir() && !p.is_symlink());
    call_driver_row(ui, driver, carried.as_deref());
}

fn call_driver_row(ui: &mut egui::Ui, driver: Option<DriverState>, carried: Option<&std::path::Path>) {
    let warn = ui.visuals().warn_fg_color;
    let why = match driver {
        None => return,
        Some(DriverState::Ready) => {
            ui.label(RichText::new(format!("{} driver installed", call::DEFAULT_DEVICE)).small());
            return;
        }
        Some(DriverState::NotLoaded) => {
            ui.label(RichText::new(format!("{} is unavailable. The driver path is occupied.", call::DEFAULT_DEVICE)).small().color(warn));
            ui.label("Restart the Mac and check Audio settings. To upgrade, choose Customize in a newer numbered installer and select PS-3300 Call.");
            return;
        }
        Some(DriverState::Missing) => format!("The {} driver is not installed.", call::DEFAULT_DEVICE),
    };
    let command = call::driver_commands(carried).install;
    ui.label(RichText::new(why).small().color(warn));
    let direct_input = "Mute in your call app first. Select your audio interface only for raw input. That bypasses Call mute and the approved mix.";
    if command.is_empty() {
        ui.label("This build has no driver to install.");
        ui.label(RichText::new(direct_input).small().color(warn));
        return;
    }
    ui.label("First install only. Leave any calls before running the command in Terminal. It restarts audio on this Mac.");
    if ui.small_button("Copy install command").on_hover_text("Copies the command to the clipboard. Running it in Terminal restarts the audio server.").clicked() {
        ui.ctx().copy_text(command.clone());
    }
    ui.collapsing("Review install command", |ui| {
        ui.add(egui::Label::new(RichText::new(&command).small().monospace()).wrap());
    });
    ui.label(RichText::new(direct_input).small().color(warn));
}

/// A short level meter of what the hub's input for `role` hears now.
fn meter(ui: &mut egui::Ui, home: &SettingsHome, role: Role) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(METER_WIDTH, 8.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let Some(input) = home.hub().input(role) else {
        return;
    };
    let db = input.level_dbfs(METER_WINDOW_S);
    let frac = ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0);
    let color = if db > -3.0 { Color32::from_rgb(220, 80, 60) } else { Color32::from_rgb(90, 180, 110) };
    let mut lit = rect;
    lit.set_width(rect.width() * frac);
    p.rect_filled(lit, 2.0, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ps3300_audio::AudioHub;
    use ps3300_audio::call::CallDevices;
    use ps3300_audio::hub::{HubInput, Opener, Writer};
    use ps3300_core::settings::Flags;
    use ps3300_mcp::settings_tools::Reach;
    use ps3300_midi::EngineConfig;

    /// A folder of the test's own, under `tag`, removed when dropped.
    pub(super) struct Dir(PathBuf);

    impl Dir {
        pub(super) fn new(tag: &str) -> Self {
            let d = ps3300_core::test_dir::fresh(&format!("settings-ui-{tag}"));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A home on a file of the test's own, with two made-up devices and a synth input at about
    /// -12 dBFS, so the meter shows, and the PS-3300 Call driver installed and listed. Nothing
    /// opens a real device.
    pub(super) fn home(dir: &Dir) -> (Arc<SettingsHome>, Writer) {
        let (home, w) = home_opening(dir, Arc::new(|_: Option<&str>, _: u16| Err("no devices in tests".to_string())));
        let devices = Arc::into_inner(outputs(&["MacBook Pro Speakers", "PS-3300 Call"], || true)).unwrap();
        home.set_call_devices(Arc::new(CallDevices { default: || Some("MacBook Pro Speakers".into()), ..devices }));
        (home, w)
    }

    /// Call output devices with fixed names, none of which opens, and the driver's bundle
    /// installed or not as `installed` says.
    fn outputs(names: &[&str], installed: fn() -> bool) -> Arc<CallDevices> {
        let list: Vec<OutputDevice> = names.iter().map(|n| OutputDevice { name: n.to_string(), channels: 2 }).collect();
        Arc::new(CallDevices {
            list: Box::new(move || list.clone()),
            open: Box::new(|_, _, _, _| Err("no devices in tests".into())),
            watch: false,
            installed,
            default: || None,
        })
    }

    /// A source build has no driver or installation command to offer.
    #[test]
    fn the_call_row_guides_source_builds_to_their_audio_interface() {
        let dir = Dir::new("driver");
        let (home, _w) = home(&dir);
        home.set_call_devices(outputs(&["MacBook Pro Speakers"], || false));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home.clone(), engine.clone(), true));
        h.run_steps(8);
        assert!(h.query_by_label_contains("driver is not installed").is_some());
        assert!(h.query_by_label_contains("Select your audio interface").is_some());
        assert!(h.query_by_label_contains("bypasses Call mute and the approved mix").is_some());
        assert!(h.query_by_label("Copy install command").is_none());
        home.set_call_devices(outputs(&["MacBook Pro Speakers"], || true));
        h.get_by_label("Close window").click();
        h.run_steps(2);
        wait_for_settings(&mut h);
        h.state_mut().settings.show();
        h.run_steps(8);
        assert!(h.query_by_label_contains("PS-3300 Call is unavailable").is_some());
        assert!(h.query_by_label_contains("Restart the Mac").is_some());
        assert!(h.query_by_label("Copy install command").is_none());
        engine.shutdown();
    }

    #[test]
    fn an_unloaded_call_driver_never_offers_a_manual_replacement() {
        let mut h = Harness::builder().with_size([430.0, 500.0]).build_ui(|ui| {
            let carried = std::path::Path::new("/Applications/Test.app/Contents/Resources/PS3300Call.driver");
            call_driver_row(ui, Some(DriverState::NotLoaded), Some(carried));
        });
        h.run_steps(8);
        assert!(h.query_by_label_contains("newer numbered installer").is_some());
        assert!(h.query_by_label_contains("driver path is occupied").is_some());
        assert!(h.query_by_label_contains("Select your audio interface").is_none());
        assert!(h.query_by_label("Copy install command").is_none());
    }

    #[test]
    fn the_call_row_copies_only_the_bundled_driver_command() {
        let carried = std::path::Path::new("/Applications/Player's $App/Contents/Resources/PS3300Call.driver");
        let command = call::driver_commands(Some(carried)).install;
        let mut h = Harness::builder().with_size([430.0, 500.0]).build_ui(move |ui| {
            call_driver_row(ui, Some(DriverState::Missing), Some(carried));
        });
        h.run_steps(8);
        assert!(h.query_by_label("Review install command").is_some());
        assert!(h.query_by_label_contains("bypasses Call mute and the approved mix").is_some());
        h.get_by_label("Copy install command").click();
        let mut copied = None;
        for _ in 0..3 {
            h.step();
            copied = copied.or_else(|| {
                h.output().platform_output.commands.iter().find_map(|c| match c {
                    egui::OutputCommand::CopyText(t) => Some(t.clone()),
                    _ => None,
                })
            });
        }
        assert_eq!(copied.as_deref(), Some(command.as_str()));
        assert!(command.contains("sudo") && command.contains("PS3300Call.driver") && command.contains("killall coreaudiod"), "{command}");

    }

    /// `home`, with its inputs opened by `open`.
    fn home_opening(dir: &Dir, open: Arc<Opener>) -> (Arc<SettingsHome>, Writer) {
        let hub = Arc::new(AudioHub::new());
        let (synth, mut w) = HubInput::synthetic("microAUDIO 22", 0, 48_000);
        w.push(&vec![0.25; 24_000]);
        hub.insert(Role::Synth, synth);
        let list = Arc::new(|| vec![InputDevice { name: "microAUDIO 22".into(), channels: 2 }, InputDevice { name: "USB Mic".into(), channels: 1 }]);
        let presets = dir.0.join("presets");
        let reach = Reach { hub, open, list, presets: Arc::new(move |_: Option<&std::path::Path>| presets.clone()) };
        (SettingsHome::load(dir.0.join(settings::FILE_NAME), &Flags::default(), reach), w)
    }

    /// Time it says why when it cannot, and the delay kept for an output is the one shown, also
    /// when it was set while the window was open. Seen failing with `follow_stage` blind to it.
    #[test]
    fn the_outputs_delay_is_shown_and_timed() {
        let dir = Dir::new("delay");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        ps3300_mcp::settings_tools::attach(&engine, home.clone());
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home.clone(), engine.clone(), true));
        let until = |h: &mut Harness<'static, WithSettings<Stand>>, done: &dyn Fn(&Harness<'static, WithSettings<Stand>>) -> bool| {
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while !done(h) && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
                h.step();
            }
            done(h)
        };
        assert!(until(&mut h, &|h| h.query_all_by_label("Heard late by").count() > 0));
        home.change(&engine, "an agent", |s| {
            s.output_delays_ms.insert("MacBook Pro Speakers".into(), 45.5);
            s.output_delays_ms.insert("Another".into(), 12.0);
        })
        .unwrap();
        assert!(until(&mut h, &|h| h.query_all_by_value("45.5 ms").count() == 1), "the output in use shows its own delay");
        h.run_steps(4);
        h.get_by_label("Time it").click();
        assert!(until(&mut h, &|h| h.query_by_label_contains("Not timed: ").is_some()), "no microphone opens here");
        assert_eq!(home.saved().output_delays_ms.len(), 2, "what was kept stays");
        engine.shutdown();
    }

    /// The window's save lays only the keys the person changed onto the file as it is when it
    /// saves: an agent's change made while the window was open stays. Seen failing with the edit
    /// copying the whole draft: the window's save wrote global_channel too, putting the agent's 9
    /// back to the 1 the window had read.
    #[test]
    fn the_window_saves_only_what_the_person_changed() {
        let dir = Dir::new("merge");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let base = home.saved();
        let mut draft = base.clone();
        home.change(&engine, "an agent", |s| s.global_channel = 9).unwrap();
        draft.midi_mode = MidiMode::Single;
        draft.mcp_port = 4400;
        let c = home.change(&engine, "the window", edits(&base, &draft)).unwrap();
        assert_eq!(c.saved, vec!["midi_mode", "mcp_port"]);
        let saved = home.saved();
        assert_eq!((saved.global_channel, saved.midi_mode, saved.mcp_port), (9, MidiMode::Single, 4400));
        engine.shutdown();
    }

    #[test]
    fn editing_one_delay_keeps_a_new_measurement_on_another_output() {
        let mut base = Settings::default();
        base.output_delays_ms.insert("Speakers".into(), 45.5);
        base.output_delays_ms.insert("Phones".into(), 20.);
        let mut draft = base.clone();
        draft.output_delays_ms.remove("Speakers");
        draft.output_delays_ms.insert("Interface".into(), 7.);
        let mut latest = base.clone();
        latest.output_delays_ms.insert("Phones".into(), 12.5);
        edits(&base, &draft)(&mut latest);
        assert_eq!(latest.output_delays_ms["Phones"], 12.5);
        assert!(!latest.output_delays_ms.contains_key("Speakers"));
        assert_eq!(latest.output_delays_ms["Interface"], 7.);
    }

    /// A save's outcome names what applies now and what waits for the next launch, and says when
    /// a device did not open.
    #[test]
    fn the_outcome_says_what_applies_when() {
        let c = Changed {
            saved: vec!["mic_input", "mcp_port"],
            applied: vec![("mic_input", Err("the mic input stays as it was: no audio input matching \"X\"".into()))],
            next_launch: vec!["mcp_port"],
        };
        let (fine, words) = outcome(&c);
        assert!(!fine);
        assert!(words.contains("Microphone saved, but not in use now") && words.contains("Assistant port saved for the next launch"), "{words}");
    }

    pub(super) fn harness(size: [f32; 2], dir: &Dir) -> (Harness<'static, WithSettings<crate::app::Ps3300App>>, Writer) {
        let (home, w) = home(dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let library = home.library();
        let window = SettingsWindow::new(home, engine.clone(), true);
        let h = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(1.0)
            .wgpu()
            .build_eframe(move |cc| WithSettings::new(crate::app::Ps3300App::new(None, cc, engine, library, 3300, true), window));
        (h, w)
    }

    /// A stand-in for the workstation: one label.
    pub(super) struct Stand;

    impl eframe::App for Stand {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            ui.label("workstation");
        }
    }

    /// The window over the stand-in, as the workstation shows it.
    pub(super) fn plain(size: [f32; 2], window: SettingsWindow) -> Harness<'static, WithSettings<Stand>> {
        Harness::builder().with_size(size).with_pixels_per_point(1.0).build_eframe(move |_| WithSettings::new(Stand, window))
    }

    #[test]
    fn opening_settings_preserves_exact_call_levels_and_a_drag_only_changes_one() {
        use egui::accesskit::Role;
        for (size, name) in [(crate::app::DEFAULT_WINDOW, "voice"), (crate::app::MIN_WINDOW, "level")] {
            let dir = Dir::new(&format!("precise-{name}"));
            let (home, _w) = home(&dir);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            home.change(&engine, "an agent", |s| {
                s.call_output.voice_mix = 0.78456855;
                s.call_output.level = 0.673814;
                s.output_delays_ms.insert("MacBook Pro Speakers".into(), 19.226);
            }).unwrap();
            let before = home.saved();
            let bytes = std::fs::read(home.path()).unwrap();
            let mut h = plain(size, SettingsWindow::new(home.clone(), engine.clone(), true));
            h.run_steps(8);
            assert_eq!(h.state().settings.draft.call_output, before.call_output);
            assert!(h.state().settings.tried.is_none(), "opening Settings must not launch a save");
            assert_eq!(std::fs::read(home.path()).unwrap(), bytes);

            h.get_by_role_and_label(Role::SpinButton, "Heard late by").scroll_to_me();
            h.run_steps(14);
            h.get_by_role_and_label(Role::SpinButton, "Heard late by").click();
            h.run_steps(3);
            h.get_by_role_and_label(Role::Label, "Heard late by").click();
            h.run_steps(3);
            assert_eq!(h.state().settings.draft.output_delays_ms, before.output_delays_ms, "focus without typing a delay");
            h.get_by_role_and_label(Role::Slider, name).scroll_to_me();
            h.run_steps(14);
            h.get_by_role_and_label(Role::SpinButton, name).click();
            h.run_steps(3);
            h.get_by_role_and_label(Role::Label, "Call output").click();
            h.run_steps(3);
            assert_eq!(h.state().settings.draft.call_output, before.call_output, "focus without typing");
            let rail = h.get_by_role_and_label(Role::Slider, name).rect();
            let at = |fraction| egui::pos2(rail.left() + rail.width() * fraction, rail.center().y);
            h.hover_at(at(0.4));
            h.run_steps(2);
            h.drag_at(at(0.4));
            h.run_steps(2);
            h.hover_at(at(0.18));
            h.run_steps(2);
            assert!(h.state().settings.call_levels.is_some(), "{name} drag at {rail:?} in {size:?}");
            assert_eq!(home.saved().call_output, before.call_output);
            assert!(h.state().settings.tried.is_none());
            h.drop_at(at(0.18));
            h.run_steps(3);
            let end = std::time::Instant::now() + Duration::from_secs(5);
            while h.state().settings.saving.is_some() && std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
                h.step();
            }
            let saved = home.saved();
            assert_eq!(saved.output_delays_ms, before.output_delays_ms);
            let (old, now) = (before.call_output, saved.call_output);
            if name == "voice" {
                assert_eq!(now.level.to_bits(), old.level.to_bits());
                assert!(now.voice_mix < 0.4);
            } else {
                assert_eq!(now.voice_mix.to_bits(), old.voice_mix.to_bits());
                assert!(now.level < 0.4);
            }
            assert_eq!(home.running().call_output, now);
            assert!(!now.on);
            engine.shutdown();
        }
    }

    #[test]
    fn opening_settings_keeps_valid_limits_and_a_temporarily_unavailable_channel() {
        let dir = Dir::new("saved-limits");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        home.change(&engine, "the window", |s| {
            s.mcp_port = 999;
            s.disk_budget_mb = Some(32);
            s.mic_input = Some(AudioInput { device: Some("USB Mic".into()), channel: 2 });
        }).unwrap();
        let expected = home.saved();
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home, engine.clone(), true));
        h.run_steps(8);
        let w = &h.state().settings;
        assert!(w.devices.is_some());
        assert_eq!((w.draft.mcp_port, w.draft.disk_budget_mb, &w.draft.mic_input),
            (expected.mcp_port, expected.disk_budget_mb, &expected.mic_input));
        assert!(w.tried.is_none());
        engine.shutdown();
    }

    #[test]
    fn changing_call_level_keeps_newer_mix_and_route() {
        let base = Settings::default();
        let mut draft = base.clone();
        draft.call_output.level = 0.32;
        let mut latest = base.clone();
        latest.call_output.voice_mix = 0.78456855;
        latest.call_output.device = Some("Selected".into());
        let mut want = latest.call_output.clone();
        want.level = 0.32;
        edits(&base, &draft)(&mut latest);
        assert_eq!(latest.call_output, want);
    }

    #[test]
    fn snapshot_settings_cancel_timing() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let mut results = egui_kittest::SnapshotResults::new();
        for (size, name) in [(crate::app::DEFAULT_WINDOW, "settings_timing"), (crate::app::MIN_WINDOW, "settings_timing_min")] {
            let dir = Dir::new(name);
            let (home, mut sw) = home(&dir);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            ps3300_mcp::settings_tools::attach(&engine, home.clone());
            let (mic, mut mw) = HubInput::synthetic("USB Mic", 0, 48_000);
            home.hub().insert(Role::Mic, mic);
            let ready = Arc::new(AtomicBool::new(false));
            let flag = ready.clone();
            let (tx, rx) = mpsc::channel();
            let resume = Mutex::new(rx);
            let devices = Arc::into_inner(outputs(&["Phones", "PS-3300 Call"], || true)).unwrap();
            home.set_call_devices(Arc::new(CallDevices {
                default: || Some("Phones".into()), watch: true,
                open: Box::new(move |name, input, voice, levels| {
                    flag.store(true, SeqCst);
                    resume.lock().unwrap().recv_timeout(Duration::from_secs(8)).map_err(|e| e.to_string())?;
                    Ok(call::CallOutput::synthetic(name, input, voice, levels))
                }),
                ..devices
            }));
            mw.push(&[0.; 480]);
            home.change(&engine, "manual", |s| {
                s.mic_input = Some(AudioInput { device: Some("USB Mic".into()), channel: 1 });
                s.output_delays_ms.insert("Phones".into(), 12.5);
            }).unwrap();
            let window = SettingsWindow::new(home.clone(), engine.clone(), true);
            let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu()
                .build_eframe(move |_| WithSettings::new(Stand, window));
            h.run_steps(8);
            sw.push(&[0.; 480]);
            mw.push(&[0.; 480]);
            h.get_by_label("Time it").click();
            h.run_steps(5);
            let until = std::time::Instant::now() + Duration::from_secs(4);
            while !ready.load(SeqCst) && std::time::Instant::now() < until {
                h.step();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(ready.load(SeqCst), "{name} never reached the fake opener");
            assert!(h.query_by_label("Cancel timing").is_some(), "give the player a way to stop the clicks");
            let cancel = h.get_by_label("Cancel timing").rect();
            assert!(cancel.bottom() < size[1] && cancel.right() < size[0], "{name}: {cancel:?}");
            h.event(egui::Event::PointerGone);
            h.run_steps(3);
            h.snapshot(name);
            results.extend(h.take_snapshot_results());
            h.get_by_label("Cancel timing").click();
            h.run_steps(4);
            tx.send(()).unwrap();
            let end = std::time::Instant::now() + Duration::from_secs(4);
            while h.state().settings.timing.is_some() && std::time::Instant::now() < end {
                h.step();
                std::thread::sleep(Duration::from_millis(5));
            }
            h.run_steps(4);
            assert!(h.query_by_label_contains("timing stopped").is_some(), "{:?}", h.state().settings.said);
            assert!(h.query_by_label("Time it").is_some());
            assert_eq!(home.saved().output_delays_ms["Phones"], 12.5);
            engine.shutdown();
        }
    }

    /// Supply the dialog's result without opening a system panel.
    fn select_input_folder(settings: &mut SettingsWindow, path: PathBuf) {
        let (tx, rx) = mpsc::channel();
        settings.agent_input_picker = Some(Mutex::new(rx));
        tx.send(path).unwrap();
    }

    #[test]
    fn input_folder_paste_uses_the_system_picker_when_available() {
        use egui::accesskit::Role;
        let dir = Dir::new("paste-input");
        let [width, height] = crate::app::MIN_WINDOW;
        let (mut h, _w) = harness([width, height], &dir);
        h.state_mut().settings.view = View::InputFolder;
        h.run_steps(8);
        let path = dir.0.canonicalize().unwrap().display().to_string();
        if pick_file::HAS_DIALOG {
            assert!(h.query_by_role_and_label(Role::TextInput, "Full folder path").is_none());
            for rect in [h.get_by_label("Choose folder…").rect(), h.get_by_label_contains("Shift-Command-G").rect()] {
                assert!(rect.left() >= 0.0 && rect.right() <= width && rect.bottom() <= height, "{rect:?}");
            }
            // A pasted path in the app must never become an alternative to system selection.
            h.event(egui::Event::Paste(path));
            h.run_steps(4);
            h.get_by_label("Allow input folder").click();
            h.run_steps(4);
            assert!(h.state().settings.agent_input_text.is_empty());
        } else {
            assert!(h.query_by_label("Choose folder…").is_none());
            h.get_by_role_and_label(Role::TextInput, "Full folder path").click();
            h.run_steps(3);
            h.event(egui::Event::Text(path.clone()));
            h.run_steps(4);
            assert_eq!(h.state().settings.agent_input_text, path);
        }
        assert!(h.state().settings.home.hub().agent_input_folder().is_none());
        h.state().settings.engine.shutdown();
    }

    #[test]
    fn input_folder_approval_is_explicit_and_independent_of_microphone_access() {
        let dir = Dir::new("client-input");
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        let hub = h.state().settings.home.hub().clone();
        h.run_steps(8);
        h.get_by_label("Microphone access").click();
        h.run_steps(6);
        select_input_folder(&mut h.state_mut().settings, dir.0.canonicalize().unwrap());
        h.run_steps(6);
        assert!(hub.agent_input_folder().is_none());
        h.get_by_label("Allow input folder").scroll_to_me();
        h.run_steps(14);
        h.get_by_label("Allow input folder").click();
        h.run_steps(6);
        assert_eq!(hub.agent_input_folder(), Some(dir.0.canonicalize().unwrap()));
        assert!(!hub.agent_record_mic.allowed() && !hub.agent_read_mic.allowed());
        h.get_by_label("Remove input access").scroll_to_me();
        h.run_steps(14);
        h.get_by_label("Remove input access").click();
        h.run_steps(6);
        assert!(hub.agent_input_folder().is_none());
        h.state().settings.engine.shutdown();
    }

    #[test]
    fn input_folder_parent_path_requires_the_resolved_folders_approval() {
        let dir = Dir::new("parent-input");
        let child = dir.0.join("samples");
        std::fs::create_dir(&child).unwrap();
        let parent = dir.0.canonicalize().unwrap();
        let (mut h, _w) = harness(crate::app::MIN_WINDOW, &dir);
        let hub = h.state().settings.home.hub().clone();
        h.state_mut().settings.view = View::InputFolder;
        select_input_folder(&mut h.state_mut().settings, child.join(".."));
        h.run_steps(8);
        h.get_by_label("Allow input folder").click();
        h.run_steps(5);
        assert!(hub.agent_input_folder().is_none());
        h.get_by_label(parent.to_str().unwrap());
        h.get_by_label("Allow resolved folder").click();
        h.run_steps(5);
        assert_eq!(hub.agent_input_folder(), Some(parent));
        h.state().settings.engine.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn input_folder_changed_link_requires_review_of_the_new_destination() {
        use std::os::unix::fs::symlink;
        let dir = Dir::new("linked-input");
        let first = dir.0.join("first");
        let next = dir.0.join("next");
        let link = dir.0.join("alias");
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&next).unwrap();
        symlink(&first, &link).unwrap();
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        let hub = h.state().settings.home.hub().clone();
        h.state_mut().settings.view = View::InputFolder;
        select_input_folder(&mut h.state_mut().settings, link.clone());
        h.run_steps(8);
        h.get_by_label("Allow input folder").click();
        h.run_steps(5);
        assert!(hub.agent_input_folder().is_none());
        h.get_by_label(first.canonicalize().unwrap().to_str().unwrap());
        std::fs::remove_file(&link).unwrap();
        symlink(&next, &link).unwrap();
        h.get_by_label("Allow resolved folder").click();
        h.run_steps(5);
        assert!(hub.agent_input_folder().is_none());
        h.get_by_label(next.canonicalize().unwrap().to_str().unwrap());
        h.get_by_label("Allow resolved folder").click();
        h.run_steps(5);
        assert_eq!(hub.agent_input_folder(), Some(next.canonicalize().unwrap()));
        h.state().settings.engine.shutdown();
    }

    #[test]
    fn input_folder_picker_requires_review_and_main_settings_revokes_it() {
        let dir = Dir::new("choose-input");
        let path = dir.0.canonicalize().unwrap().join("Long folder name ".repeat(9));
        std::fs::create_dir(&path).unwrap();
        let [width, height] = crate::app::MIN_WINDOW;
        let (mut h, _w) = harness([width, height], &dir);
        let hub = h.state().settings.home.hub().clone();
        hub.agent_read_mic.set_from_window(true);
        h.run_steps(8);
        h.get_by_label("Saved take access on");
        assert!(h.query_by_label("Recording access on").is_none());
        h.get_by_label("Input folder…").scroll_to_me();
        h.run_steps(16);
        let button = h.get_by_label("Input folder…").rect();
        assert!(button.right() < width && button.bottom() < height, "{button:?}");
        h.get_by_label("Input folder…").click();
        h.run_steps(6);
        assert_eq!(h.state().settings.view, View::InputFolder);
        select_input_folder(&mut h.state_mut().settings, path.clone());
        h.run_steps(6);
        assert!(hub.agent_input_folder().is_none());
        if pick_file::HAS_DIALOG {
            h.get_by_label("Change folder…");
            assert!(h.query_by_role_and_label(egui::accesskit::Role::TextInput, "Full folder path").is_none());
        }
        let full = h.get_by_label(path.to_str().unwrap()).rect();
        assert!(full.left() >= 0.0 && full.right() <= width && full.height() > 20.0, "{full:?}");
        h.get_by_label("Allow input folder").click();
        h.run_steps(6);
        let granted = path.canonicalize().unwrap();
        assert_eq!(hub.agent_input_folder().as_ref(), Some(&granted));
        h.get_by_label("Back to Settings").click();
        h.run_steps(6);
        assert_eq!(h.state().settings.view, View::All);
        h.get_by_label("Input folder on until quit");
        let full = h.get_by_label(granted.to_str().unwrap()).rect();
        assert!(full.left() >= 0.0 && full.right() <= width && full.height() > 20.0, "{full:?}");
        h.get_by_label("Remove input access").scroll_to_me();
        h.run_steps(16);
        h.get_by_label("Remove input access").click();
        h.run_steps(6);
        assert!(hub.agent_input_folder().is_none());
        assert!(h.query_by_label("Input folder on until quit").is_none());
        assert!(h.state().settings.agent_input_text.is_empty());
        assert!(h.state().settings.resolved_input.is_none());
        assert!(hub.agent_read_mic.allowed() && !hub.agent_record_mic.allowed());
        hub.agent_record_mic.set_from_window(true);
        h.run_steps(3);
        h.get_by_label("Recording access on");
        h.get_by_label("Saved take access on");
        hub.agent_read_mic.set_from_window(false);
        h.run_steps(3);
        h.get_by_label("Recording access on");
        assert!(h.query_by_label("Saved take access on").is_none());
        h.state().settings.engine.shutdown();
    }

    #[test]
    fn input_folder_cancel_preserves_a_draft_and_back_discards_late_results() {
        let dir = Dir::new("cancel-input");
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        let hub = h.state().settings.home.hub().clone();
        h.state_mut().settings.view = View::InputFolder;
        select_input_folder(&mut h.state_mut().settings, dir.0.clone());
        h.run_steps(6);
        let (tx, rx) = mpsc::channel();
        h.state_mut().settings.agent_input_picker = Some(Mutex::new(rx));
        drop(tx);
        h.run_steps(8);
        assert_eq!(h.state().settings.agent_input_text, dir.0.display().to_string());
        assert!(h.state().settings.agent_input_picker.is_none());
        let (tx, rx) = mpsc::channel();
        h.state_mut().settings.agent_input_picker = Some(Mutex::new(rx));
        h.run_steps(3);
        h.get_by_label("Allow input folder").click();
        h.run_steps(4);
        h.get_by_label("Back to Settings").click();
        h.run_steps(4);
        assert!(tx.send(dir.0.clone()).is_err());
        assert!(h.state().settings.agent_input_text.is_empty());
        assert!(hub.agent_input_folder().is_none());
        h.state().settings.engine.shutdown();
    }

    #[test]
    fn microphone_permission_needs_the_players_confirmation_for_each_use() {
        let dir = Dir::new("mic-permissions");
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        let hub = h.state().settings.home.hub().clone();
        h.run_steps(8);
        let mut click = |name: &str| {
            h.get_by_label(name).click();
            h.run_steps(6);
        };
        assert!(!hub.agent_read_mic.allowed() && !hub.agent_record_mic.allowed());
        click("Microphone access");
        click("Allow recording");
        assert!(!hub.agent_record_mic.allowed());
        click("Keep off");
        assert!(!hub.agent_record_mic.allowed());
        click("Allow recording");
        click("Confirm recording");
        assert!(hub.agent_record_mic.allowed() && !hub.agent_read_mic.allowed());
        click("Allow saved takes");
        assert!(!hub.agent_read_mic.allowed());
        click("Confirm saved takes");
        assert!(hub.agent_read_mic.allowed());
        click("Stop recording access");
        assert!(!hub.agent_record_mic.allowed() && hub.agent_read_mic.allowed());
        click("Stop saved take access");
        click("Back to Settings");
        assert!(!hub.agent_read_mic.allowed());
    }

    /// The switch for program writes starts off, asks for a second click, is taken back with one, and
    /// turns on neither microphone permission. The list of settings says while it is on, and the settings
    /// file stays as it was, byte for byte. Seen failing with the first click turning it on, and with the
    /// page writing the switch into the settings file.
    #[test]
    fn program_writes_need_the_players_confirmation_and_are_not_saved() {
        let dir = Dir::new("program-permission");
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        let home = h.state().settings.home.clone();
        let hub = home.hub().clone();
        h.run_steps(8);
        let click = |h: &mut Harness<'static, WithSettings<crate::app::Ps3300App>>, name: &str| {
            h.get_by_label(name).click();
            h.run_steps(6);
        };
        assert!(!hub.agent_write_programs.allowed() && h.query_by_label("Program writes on").is_none());
        let file = || std::fs::read_to_string(home.path()).ok();
        let before = file();
        for name in [STORED_PROGRAMS, ALLOW_PROGRAM_WRITES, "Keep off", ALLOW_PROGRAM_WRITES] {
            click(&mut h, name);
            assert!(!hub.agent_write_programs.allowed(), "{name}");
        }
        click(&mut h, "Confirm program writes");
        assert!(hub.agent_write_programs.allowed() && !hub.agent_record_mic.allowed() && !hub.agent_read_mic.allowed());
        click(&mut h, "Back to Settings");
        let _ = h.get_by_label("Program writes on");
        assert_eq!(file(), before, "the settings file while the switch is on");
        let saved = serde_json::to_string(&home.saved()).unwrap();
        assert!(!saved.contains("program_writes") && !saved.contains("write_programs"), "{saved}");
        click(&mut h, STORED_PROGRAMS);
        click(&mut h, "Stop program writes");
        assert!(!hub.agent_write_programs.allowed());
        click(&mut h, "Back to Settings");
        assert!(h.query_by_label("Program writes on").is_none());
        h.state().settings.engine.shutdown();
    }

    /// The page with the switch, as it asks to be confirmed, and the list of settings with every
    /// permission on, at the size the app opens with and at the smallest: nothing leaves the window.
    #[test]
    fn snapshot_program_writes() {
        for (size, end) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
            let dir = Dir::new(&format!("snap-programs{end}"));
            let (mut h, _w) = harness(size, &dir);
            h.run_steps(8);
            let inside = |h: &Harness<'static, WithSettings<crate::app::Ps3300App>>, label: &str| {
                let r = h.get_by_label(label).rect();
                let half = WINDOW_SIZE.x.min(size[0] - 40.0) / 2.0;
                assert!((r.left() - size[0] / 2.0).abs() <= half && (r.right() - size[0] / 2.0).abs() <= half, "{label} at {r:?} in {size:?}");
                assert!(r.bottom() <= size[1], "{label} at {r:?} in {size:?}");
            };
            for name in [STORED_PROGRAMS, ALLOW_PROGRAM_WRITES] {
                if size == crate::app::MIN_WINDOW {
                    h.get_by_label(name).scroll_to_me();
                    h.run_steps(6);
                }
                h.get_by_label(name).click();
                h.run_steps(6);
            }
            for label in ["Keep off", "Confirm program writes", "Back to Settings"] {
                inside(&h, label);
            }
            h.try_snapshot(format!("settings_program_writes{end}")).unwrap();
            h.get_by_label("Confirm program writes").click();
            h.run_steps(6);
            let hub = h.state().settings.home.hub().clone();
            hub.agent_record_mic.set_from_window(true);
            hub.agent_read_mic.set_from_window(true);
            h.get_by_label("Back to Settings").click();
            h.run_steps(6);
            h.get_by_label("Program writes on").scroll_to_me();
            h.run_steps(8);
            for label in ["Microphone access", STORED_PROGRAMS, "Recording access on", "Saved take access on", "Program writes on", "Input folder…"] {
                inside(&h, label);
                assert!(h.get_by_label(label).rect().height() < 30.0, "{label} stands on one line");
            }
            h.try_snapshot(format!("settings_permissions_on{end}")).unwrap();
            h.state().settings.engine.shutdown();
        }
    }

    /// The window at a first launch, over the workstation at the size it opens with: every
    /// setting has its row and its note on when it applies.
    #[test]
    fn snapshot_settings_default_window() {
        let dir = Dir::new("snap-default");
        let (mut h, _w) = harness(crate::app::DEFAULT_WINDOW, &dir);
        h.run_steps(8);
        // Each row's label names its control too, so a label is found at least once.
        for label in ["MIDI port", "Global channel", "Multi-channel MIDI", "Synth audio input", "Microphone", "Echo cancelling", "Sing chords", "Sing pitch", "Sing key", "Sing meter", "Talkbox panels", "Vocoder and loop output", "Heard late by", "Time it", "Call output", "Presets folder", "Assistant port", "Assistant tools", "Disk budget", "Save folders", "Detect again"] {
            assert!(h.get_all_by_label(label).count() >= 1, "{label}");
        }
        // Now: MIDI port, Global channel, both inputs, Echo cancelling, Sing's four, Talkbox panels, Vocoder
        // output, the call output, Presets folder. Next launch: MIDI mode, Assistant port, Assistant tools, Disk budget, Save folders.
        assert_eq!(h.get_all_by_label("applies at next launch").count(), 5);
        assert_eq!(h.get_all_by_label("applies now").count(), 13);
        // The foot names the program, its version and whose it is not.
        let version = format!("PS-3300 Workstation {}", ps3300_mcp::BUILD_VERSION.split('+').next().unwrap());
        let _ = h.get_by_label(&version);
        // The last line lies inside the window, which is centred. Seen failing at 570 points high.
        let last = h.get_by_label("Not made or endorsed by Korg.").rect();
        let bottom = (crate::app::DEFAULT_WINDOW[1] + WINDOW_SIZE.y) / 2.0;
        assert!(last.bottom() + 4.0 <= bottom, "{last:?} against the window's bottom at {bottom}");
        h.snapshot("settings_default_window");
    }

    pub(super) fn wait_for_settings<A>(h: &mut Harness<'static, WithSettings<A>>) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while h.state().settings.saving.is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            h.step();
        }
        assert!(h.state().settings.saving.is_none());
        h.step();
    }

    #[test]
    fn done_and_close_drain_edits_made_during_a_save() {
        for button in ["Done", "Close window"] {
            let dir = Dir::new("queued-close");
            let (home, _w) = home(&dir);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::at_launch(home.clone(), engine.clone()));
            h.run_steps(4);
            // Hold the first worker's reply until the second edit and the close have both happened.
            let (tx, rx) = mpsc::channel();
            let window = &mut h.state_mut().settings;
            window.draft.mic_input = Some(AudioInput { device: Some("USB Mic".into()), channel: 2 });
            window.tried = Some(window.draft.clone());
            window.saving = Some(Mutex::new(rx));
            let first = home.change(&engine, "the window", edits(&window.base, &window.draft)).unwrap();
            home.change(&engine, "another edit", |s| s.mcp_port = 4400).unwrap();
            window.draft.echo_cancel.preset = EchoPreset::DeskSpeakers;
            h.get_by_label(button).click();
            h.run_steps(3);
            assert!(h.state().settings.open, "{button} must wait for the queued edit");
            tx.send(Ok(first)).unwrap();
            h.step();
            wait_for_settings(&mut h);
            assert!(!h.state().settings.open, "{button} should finish without a second click");
            let (again, _writer) = self::home(&dir);
            let saved = again.running();
            assert!(again.found_at_launch());
            assert_eq!(saved.synth_input, Some(AudioInput::default()));
            assert_eq!(saved.mic_input, Some(AudioInput { device: Some("USB Mic".into()), channel: 2 }));
            assert_eq!(saved.echo_cancel.preset, EchoPreset::DeskSpeakers);
            assert!(!saved.call_output.on);
            assert_eq!(saved.mcp_port, 4400, "leave concurrent edits alone");
            engine.shutdown();
        }
    }

    #[test]
    fn an_unwritable_first_launch_can_close_explicitly_without_saving() {
        let dir = Dir::new("close-unwritable");
        let (home, _w) = home(&dir);
        std::fs::create_dir(home.path()).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::at_launch(home.clone(), engine.clone()));
        h.run_steps(4);
        h.get_by_label("Done").click();
        h.run_steps(3);
        wait_for_settings(&mut h);
        assert!(h.query_by_label_contains("Not saved").is_some());
        h.get_by_label("Close window").click();
        h.run_steps(3);
        assert!(h.state().settings.open, "require a deliberate choice to skip the initial save");
        h.get_by_label("Close without saving").click();
        h.run_steps(3);
        assert!(!h.state().settings.open);
        assert!(h.state().settings.saving.is_none());
        assert!(home.path().is_dir());
        engine.shutdown();
    }

    #[test]
    fn a_refused_save_keeps_setup_open_for_retry() {
        let dir = Dir::new("close-retry");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::at_launch(home.clone(), engine.clone()));
        h.run_steps(4);
        let folder = dir.0.join("missing");
        h.state_mut().settings.draft.presets_dir = Some(folder.clone());
        h.get_by_label("Done").click();
        h.run_steps(3);
        wait_for_settings(&mut h);
        h.run_steps(2);
        assert!(h.state().settings.open);
        assert!(h.query_by_label_contains("Not saved").is_some());
        assert!(h.query_by_label("Close without saving").is_none(), "edits are still pending");
        assert!(!home.path().exists());
        std::fs::create_dir(&folder).unwrap();
        h.get_by_label("Retry save").click();
        h.run_steps(3);
        wait_for_settings(&mut h);
        assert_eq!(home.saved().presets_dir, Some(folder));
        h.get_by_label("Done").click();
        h.run_steps(3);
        assert!(!h.state().settings.open);
        engine.shutdown();
    }

    /// Closing the window a first launch opened writes the file, so the next launch does not open
    /// it again. Seen failing with the close's write taken out of `on_end_pass`: no file after
    /// the close.
    #[test]
    fn closing_the_first_launch_window_keeps_a_file() {
        let dir = Dir::new("close");
        let (home, _w) = home(&dir);
        let path = home.path().to_path_buf();
        assert!(!path.exists() && !home.found_at_launch());
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home, engine.clone(), true));
        h.run_steps(2);
        assert!(h.get_all_by_label("Global channel").count() >= 1, "open at a first launch");
        assert!(!path.exists(), "opening writes nothing");
        h.get_by_label("Close window").click();
        h.run_steps(2);
        wait_for_settings(&mut h);
        assert!(h.query_by_label("Global channel").is_none(), "closed");
        assert!(path.exists(), "the close wrote the file");
        let (home, _w2) = self::home(&dir);
        assert!(home.found_at_launch(), "so the next launch is no first launch");
        engine.shutdown();
    }

    /// The same at the smallest window the app allows: the window fits and scrolls.
    #[test]
    fn snapshot_settings_min_window() {
        let dir = Dir::new("snap-min");
        let (mut h, _w) = harness(crate::app::MIN_WINDOW, &dir);
        h.run_steps(8);
        assert!(h.get_all_by_label("MIDI port").count() >= 1);
        h.snapshot("settings_min_window");
    }

    /// Sloppy at the smallest window: its box and amount sit on the Talkbox panels row, in the
    /// room that row left empty, inside the window and clear of the row's "applies now", with no
    /// row moved down for it and everything the window showed before still there. Moving the
    /// amount turns Sloppy on and saves it; the box turns it off and keeps the amount. Seen failing
    /// with the row's `sloppy_controls` call off (no node called Sloppy) and with `sloppy` left out
    /// of `edits` (still off at 50 in the file after the amount moved).
    #[test]
    fn snapshot_settings_min_window_sloppy() {
        let dir = Dir::new("snap-min-sloppy");
        let [w, h0] = crate::app::MIN_WINDOW;
        let (mut h, _w) = harness([w, h0], &dir);
        h.run_steps(8);
        let home = h.state().settings.home.clone();
        for label in ["MIDI port", "Global channel", "Multi-channel MIDI", "Synth audio input", "Microphone", "Echo cancelling", "Sing chords", "Sing pitch", "Sing key", "Sing meter", "Talkbox panels", "Vocoder and loop output", "Heard late by", "Time it", "Call output", "Presets folder", "Assistant port", "Assistant tools", "Disk budget", "Save folders", "Detect again"] {
            assert!(h.get_all_by_label(label).count() >= 1, "{label}");
        }
        assert_eq!(h.get_all_by_label("applies at next launch").count(), 5);
        assert_eq!(h.get_all_by_label("applies now").count(), 13);
        let y = |h: &Harness<'static, WithSettings<crate::app::Ps3300App>>, label: &str| h.get_by_label(label).rect().center().y;
        let row = y(&h, "Talkbox panels");
        let (switch, amount) = (h.get_by_label("Sloppy").rect(), h.get_by_label_contains("Sloppy amount").rect());
        // A slider's tooltip names its value box, at the right end of its track.
        assert!((switch.center().y - row).abs() < 6.0 && (amount.center().y - row).abs() < 6.0, "on the row at {row}: {switch:?} {amount:?}");
        let on_row = |h: &Harness<'static, WithSettings<crate::app::Ps3300App>>, label: &str| {
            h.get_all_by_label(label).map(|n| n.rect()).find(|r| (r.center().y - row).abs() < 6.0).unwrap_or_else(|| panic!("no {label} on the row"))
        };
        let (three, applies) = (on_row(&h, "3"), on_row(&h, "applies now"));
        assert!(three.right() < switch.left() && switch.right() < amount.left(), "the panels, the box, then its amount: {three:?} {switch:?} {amount:?}");
        assert!(amount.right() < applies.left() && applies.right() <= w, "clear of the row's note, inside the window: {amount:?} {applies:?}");
        // The row is no taller: the picker under it is one row's step down, as the row is from the one above.
        let (above, under) = (y(&h, "Sing meter"), h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Vocoder and loop output").rect().center().y);
        assert_eq!(under - row, row - above, "Sing meter at {above}, Talkbox panels at {row}, the output picker at {under}");
        assert!(under < h0, "{under}");

        let saved = |h: &mut Harness<'static, WithSettings<crate::app::Ps3300App>>, want: &dyn Fn(Sloppy) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            // Until the file has it and the window has read the save's answer, so the picture
            // always has the line the save leaves at the top.
            while (!want(home.saved().sloppy) || h.state().settings.saving.is_some()) && std::time::Instant::now() < deadline {
                h.run_steps(1);
                std::thread::sleep(Duration::from_millis(20));
            }
            h.run_steps(2);
            home.saved().sloppy
        };
        let was = home.saved().sloppy;
        assert!(!was.on && was.amount_pct <= 50, "{was:?}");
        // A press near the right end of the amount's track.
        let far = egui::pos2(amount.left() - 14.0, amount.center().y);
        h.hover_at(far);
        h.run_steps(2);
        h.drag_at(far);
        h.run_steps(2);
        h.drop_at(far);
        h.run_steps(4);
        let moved = saved(&mut h, &|s| s.on);
        assert!(moved.on && moved.amount_pct > 50, "moving the amount turned Sloppy on and saved it: {moved:?}");
        h.snapshot("settings_min_window_sloppy");
        h.get_by_label("Sloppy").click();
        h.run_steps(4);
        assert_eq!(saved(&mut h, &|s| !s.on), Sloppy { on: false, ..moved }, "the box turns it off and keeps the amount");
        h.state().settings.engine.shutdown();
    }

    /// Leave one change on each side of the current patch so both commands could change it.
    fn history_windows(tag: &str, mut check: impl FnMut(&mut Harness<'static, WithSettings<crate::app::Ps3300App>>, &Engine)) {
        for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                let dir = Dir::new(&format!("{tag}-{}-{theme:?}", size[0]));
                let (mut h, _writer) = harness(size, &dir);
                let engine = h.state().settings.engine.clone();
                let cc = usize::from(ps3300_core::cc::panel::DLPF_CUTOFF);
                engine.write(|s| {
                    for (label, value) in [("Bright keys", 103), ("Soft keys", 51)] {
                        let mut patch = s.live_patch.clone();
                        patch.panels[0][cc] = value;
                        s.load_patch(label, patch);
                    }
                    s.undo().unwrap();
                    assert!(s.history.can_undo() && s.history.can_redo());
                });
                h.input_mut().system_theme = Some(theme);
                h.run_steps(8);
                assert_eq!(h.ctx.system_theme(), Some(theme));
                check(&mut h, &engine);
            }
        }
    }

    #[test]
    fn settings_and_setup_hold_patch_history_until_done() {
        use egui::{Key, Modifiers};
        use egui_kittest::kittest::NodeT;
        history_windows("history", |h, engine| {
            let before = engine.live_patch();
            let revision = || engine.read(|s| s.history.revision());
            let rev = revision();
            for setup in [false, true] {
                if setup {
                    h.get_by_label("Set up").click();
                    h.run_steps(8);
                    h.get_by_label("Play your first note");
                }
                let hint = h.get_by_label("Close this window to undo or redo patch edits.").rect();
                assert!(h.ctx.content_rect().contains_rect(hint));
                for (label, mods) in [("Undo", Modifiers::COMMAND), ("Redo", Modifiers::COMMAND | Modifiers::SHIFT)] {
                    h.key_press_modifiers(mods, Key::Z);
                    h.run_steps(3);
                    assert_eq!(revision(), rev, "shortcut {label}");
                    #[cfg(target_os = "macos")]
                    {
                        let ctx = h.ctx.clone();
                        h.state_mut().app.test_history_menu(&ctx, label == "Redo");
                        assert_eq!(revision(), rev, "menu {label}");
                    }
                    assert!(h.get_by_label(label).accesskit_node().is_disabled());
                    h.get_by_label(label).click();
                    h.run_steps(3);
                    assert_eq!(revision(), rev, "toolbar {label}");
                }
                assert_eq!(engine.live_patch(), before);
                assert!(h.state().settings.open);
            }
            h.get_by_label("Done").click();
            h.run_steps(3);
            wait_for_settings(h);
            h.run_steps(3);
            assert!(!h.state().settings.open);
            assert!(!h.get_by_label("Undo").accesskit_node().is_disabled());
            h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            h.run_steps(3);
            assert_ne!(engine.live_patch(), before);
            h.get_by_label("Redo").click();
            h.run_steps(4);
            assert_eq!(engine.live_patch(), before);
        });
    }

    #[test]
    fn settings_history_protects_a_queued_open_in_the_same_frame() {
        use egui::{Key, Modifiers};
        history_windows("request", |h, engine| {
            h.state_mut().settings.open = false;
            h.run_steps(12);
            let rev = engine.read(|s| s.history.revision());
            ask_to_open(&h.ctx);
            #[cfg(target_os = "macos")]
            {
                let ctx = h.ctx.clone();
                h.state_mut().app.test_history_menu(&ctx, true);
            }
            h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
            h.run_steps(4);
            assert!(h.state().settings.open);
            assert_eq!(engine.read(|s| s.history.revision()), rev);
        });
    }

    #[test]
    fn settings_history_still_edits_focused_text() {
        use egui::{Event, Key, Modifiers, accesskit::Role};
        history_windows("text", |h, engine| {
            let rev = engine.read(|s| s.history.revision());
            let field = Role::TextInput;
            h.get_by_role_and_label(field, "Save folders").scroll_to_me();
            h.run_steps(10);
            h.get_by_role_and_label(field, "Save folders").click();
            h.run_steps(6);
            assert!(h.ctx.text_edit_focused());
            h.event(Event::Text("Sketches".into()));
            h.run_steps(8);
            assert_eq!(h.state().settings.save_dirs_text, "Sketches");
            for (mods, expected) in [(Modifiers::COMMAND, ""), (Modifiers::COMMAND | Modifiers::SHIFT, "Sketches")] {
                h.key_press_modifiers(mods, Key::Z);
                h.run_steps(4);
                assert_eq!(h.state().settings.save_dirs_text, expected);
            }
            #[cfg(target_os = "macos")]
            for (redo, expected) in [(false, ""), (true, "Sketches")] {
                // Pass the event forwarded by the Edit menu to the next text field frame.
                let ctx = h.ctx.clone();
                h.state_mut().app.test_history_menu(&ctx, redo);
                let event = ctx.input_mut(|i| i.events.pop()).unwrap();
                assert!(matches!(event, Event::Key { key: Key::Z, pressed: true, .. }));
                h.event(event);
                h.run_steps(4);
                assert_eq!(h.state().settings.save_dirs_text, expected);
            }
            assert_eq!(engine.read(|s| s.history.revision()), rev);
            assert!(!h.state().settings.home.path().exists());
        });
    }

    /// With a settings file the window starts closed, and Cmd+, opens it.
    #[test]
    fn a_shortcut_opens_the_window() {
        let dir = Dir::new("shortcut");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let window = SettingsWindow::new(home, engine.clone(), false);
        assert!(!window.open, "closed when there was a file");
        let mut h = plain(crate::app::MIN_WINDOW, window);
        h.run_steps(2);
        assert!(h.query_by_label("Global channel").is_none(), "not open yet");
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Comma);
        h.run_steps(4);
        assert!(h.get_all_by_label("Global channel").count() >= 1);
        engine.shutdown();
    }

    /// A microphone a voice mode opens while the window is open shows in its row, and the window
    /// does not save its old "Off" over it.
    #[test]
    fn a_mic_a_voice_mode_opened_shows_in_the_open_window() {
        let dir = Dir::new("follow-mic");
        // The opener keeps each input's writer, as a dropped one reads as a stopped device.
        let writers = Mutex::new(Vec::new());
        let open = move |hint: Option<&str>, channel: u16| {
            let (input, mut w) = HubInput::synthetic(hint.unwrap_or("Default Input"), channel, 48_000);
            w.push(&[0.0; 480]);
            writers.lock().unwrap().push(w);
            Ok(input)
        };
        let (home, _w) = home_opening(&dir, Arc::new(open));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home.clone(), engine.clone(), true));
        h.run_steps(2);
        assert_eq!(h.state().settings.draft.mic_input, None);
        home.open_mic(&engine).unwrap();
        h.run_steps(4);
        assert_eq!(h.state().settings.draft.mic_input, Some(AudioInput { device: None, channel: 1 }));
        assert!(home.saved().mic_input.is_some());
        engine.shutdown();
    }

    /// The toolbar's Settings button opens the window, at the size the app opens with and at the
    /// smallest, and Talk is on the same toolbar.
    #[test]
    fn the_toolbar_button_opens_the_window() {
        for (size, talk) in [(crate::app::DEFAULT_WINDOW, "Talk / Stage"), (crate::app::MIN_WINDOW, "Talk / Views")] {
            let dir = Dir::new("button");
            let (home, _w) = home(&dir);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let window = SettingsWindow::new(home, engine.clone(), false);
            let library = ps3300_core::preset::PresetLibrary::new(std::env::temp_dir());
            let app_engine = engine.clone();
            let mut h = Harness::builder()
                .with_size(size)
                .with_pixels_per_point(1.0)
                .build_eframe(move |cc| WithSettings::new(crate::app::Ps3300App::new(None, cc, app_engine, library, 3300, true), window));
            h.run_steps(4);
            assert!(h.query_by_label("Microphone").is_none(), "closed at {size:?}");
            let _ = h.get_by_label(talk);
            h.get_by_label("Settings").click();
            h.run_steps(4);
            assert!(h.get_all_by_label("Microphone").count() >= 1, "open at {size:?}");
            engine.shutdown();
        }
    }

    /// The pointer over the window's controls leaves it drawing, and a change made there saves.
    /// Seen failing with the window drawn from an egui plugin's end of pass, as it first was: the
    /// pass stalled on the plugin's own lock and panicked after 10 s ("Deadlock?").
    #[test]
    fn the_pointer_over_the_window_leaves_it_drawing() {
        let dir = Dir::new("hover");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home.clone(), engine.clone(), true));
        h.run_steps(2);
        let picker = egui::accesskit::Role::ComboBox;
        h.get_by_role_and_label(picker, "Global channel").hover();
        h.run_steps(2);
        h.get_by_role_and_label(picker, "Global channel").click();
        h.run_steps(2);
        h.get_by_label("Channel 4").click();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while home.saved().global_channel != 4 && std::time::Instant::now() < deadline {
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(home.saved().global_channel, 4, "the change made with the pointer over the window saved");
        engine.shutdown();
    }
}
