//! Set up opens on first launch and from Settings. Play a key on the PS-3300.
//! Its inputs are for saved speech, recording and voice. Settings save as they change.

use eframe::egui::{self, RichText};
use ps3300_audio::hub::Role;
use ps3300_core::settings::EchoPreset;
use ps3300_mcp::heard;
use ps3300_midi::{ConnectionStatus, EngineStatus};

use super::{CONTROL_WIDTH, METER_WINDOW_S, SettingsWindow, View, input_picker, meter};
use crate::app::heard_return;
use crate::echo_ui;

/// The height in points for the five rows and their controls.
pub(super) const HEIGHT: f32 = 500.0;
const ACTION_HEIGHT: f32 = 28.0;
pub(super) const DETECT_HELP: &str = "Save edits first. Reconnecting stops notes and reads the current sound and MIDI mode using this session's port selection.";
pub(super) const WAITING: &str = "Waiting for MIDI access. If another app has the PS-3300, close it. This window will try again.";

/// The input level above which the meter reports a signal, in dBFS.
const HEARD_DB: f32 = -50.0;

/// How a row stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Ok,
    /// It needs the person.
    Todo,
    /// It can stay as it is.
    Optional,
}

/// What a row says: how it stands, and the sentence under its name.
pub(super) type Said = (Mark, String);

fn synth_row(s: &EngineStatus, waiting_for_midi: bool) -> Said {
    match &s.connection {
        ConnectionStatus::Connected { port_name } if midi_help(s).is_some() => (
            Mark::Todo,
            format!("{port_name} is open. Check the MIDI mode below before playing."),
        ),
        ConnectionStatus::Connected { port_name } if !s.mode_detected => (
            Mark::Todo,
            format!("{port_name} is open. Once the PS-3300 has started, choose Detect again if its MIDI mode is still unknown."),
        ),
        ConnectionStatus::Connected { port_name } => (Mark::Ok, format!("Connected to {port_name}. Choose Done and play a key on the PS-3300. Listen through its audio output.")),
        ConnectionStatus::SingleChannelWarning { port_name } => (Mark::Todo, format!("Found {port_name}. Play a key on the PS-3300. Choose Detect again before editing panels.")),
        ConnectionStatus::Disconnected if waiting_for_midi => (Mark::Todo, WAITING.into()),
        ConnectionStatus::Disconnected if !s.midi_enabled => (Mark::Todo, "MIDI is off in this window. Choose Done to edit offline. Restart with MIDI enabled to play the synth.".into()),
        ConnectionStatus::Disconnected => (Mark::Todo, format!("{} Listen through the synth's audio output. Choose Done to edit offline.", unavailable_port(s))),
    }
}

fn direct_port(name: &str) -> bool {
    ps3300_midi::ports::port_matches(name, None) && name.to_ascii_lowercase().contains("sound")
}

fn unavailable_port(s: &EngineStatus) -> String {
    let wanted = s.port_override.as_deref();
    if s.available_ports.iter().any(|p| ps3300_midi::ports::port_matches(p, wanted)) {
        return "A matching MIDI output is listed but not open. In All settings, check the port and choose Detect again.".into();
    }
    match wanted {
        Some(name) if direct_port(name) => format!("MIDI output “{name}” is not listed. Check power and the USB data cable."),
        Some(name) => format!("MIDI output “{name}” is not listed. Check the connection or choose another port."),
        None => "PS-3300 MIDI output not listed. Check power and the USB data cable. The app keeps looking.".into(),
    }
}

/// The same recovery advice belongs in Set up, Settings and the connection light.
pub(crate) fn midi_help(s: &EngineStatus) -> Option<String> {
    let port = match &s.connection {
        ConnectionStatus::Disconnected => return s.midi_enabled.then(|| unavailable_port(s)),
        ConnectionStatus::Connected { port_name } | ConnectionStatus::SingleChannelWarning { port_name } => port_name,
    };
    if !s.on_hardware() || s.mode_detected {
        return None;
    }
    // A substring or automatic selection can resolve to either the synth or its DIN jack.
    let direct = direct_port(port);
    if ps3300_midi::ports::port_matches(port, None) && port.to_ascii_lowercase().contains("midi out") {
        return Some("MIDI OUT goes to the DIN jack. To play this PS-3300 over USB, select PS-3300 SOUND in Settings.".into());
    }
    if s.midi_input_open == Some(false) {
        if !direct {
            return Some("Output only. Check the MIDI return from the synth and choose Detect again.".into());
        }
        return Some("Output only. Check the KBD/KNOB input, reconnect USB and choose Detect again.".into());
    }
    let reason = s.mode_probe_error?;
    if reason != ps3300_midi::mode_probe::NO_EDIT_REPLY {
        return Some(format!("MIDI check failed because {reason}. Choose Detect again before editing."));
    }
    if let Some(ch) = s.reported_global_channel()
        && ch != s.layout.global_channel + 1
    {
        return Some(format!("PS-3300 reported Global channel {ch}. Choose channel {ch} in Settings, then Detect again."));
    }
    Some(match &s.capabilities {
        None if !direct => "No identity or edit buffer reply during detection. Check both MIDI directions and choose Detect again.",
        None => "No identity or edit buffer reply during detection. Try a direct USB connection and choose Detect again.",
        Some(c) if !c.is_ps3300 => "Another device answered. Select the PS-3300 SOUND port before editing.",
        Some(_) => "PS-3300 identified. No edit buffer reply during detection. Check play mode and choose Detect again.",
    }.into())
}

pub(super) fn mode_row(s: &EngineStatus) -> Said {
    let mismatch = matches!(s.connection, ConnectionStatus::SingleChannelWarning { .. });
    match (s.connection.is_connected(), s.mode_detected, s.layout.multi_channel) {
        (false, ..) => (Mark::Todo, "The app checks this when the PS-3300 connects.".into()),
        // The app sends as the synth does not take it. A synth that has each panel on its own channel is
        // only read again.
        (true, _, multi) if mismatch => {
            let steps = if multi { format!(" If this stays, change the synth. {ONE_BY_ONE}") } else { String::new() };
            (Mark::Todo, format!("The MIDI modes may differ. Edits could reach the wrong panel. Choose Detect again.{steps}"))
        }
        (true, true, true) => (Mark::Ok, "Each panel can play independently.".into()),
        (true, false, _) => (Mark::Todo, midi_help(s).unwrap_or_else(|| "Not read yet. Check the Global channel in All settings.".into())),
        _ => (Mark::Todo, format!("To play each panel separately, change the synth's MIDI mode. {ONE_BY_ONE}")),
    }
}

/// How the synth is set to play each panel by itself.
const ONE_BY_ONE: &str = "First store your sound on it, because switching off loses it. Switch the synth off. Hold PANEL while switching on. Press \
     PROG 11, then PROG 16 to save. Choose Detect again.";

/// Over the inputs and what is heard through them.
const SOUND_AND_VOICE: &str = "For Play from the keys, recording and voice";

/// A level identifies a signal on an input. The player checks which instrument made it.
pub(super) fn sound_row(device: Option<&str>, db: Option<f32>) -> Said {
    match (device, db) {
        (None, _) => (Mark::Todo, "Play from the keys, recording and measuring need this. Connect a cable from the synth's main audio output to an input of your audio interface, and choose that input here.".into()),
        (Some(d), Some(db)) if db > HEARD_DB => (Mark::Ok, format!("Signal detected on {d}. Check that the meter follows the notes you play.")),
        (Some(d), _) => (Mark::Todo, format!("Low or no signal on {d}. Play a key on the synth and check the input and channel.")),
    }
}

pub(super) fn mic_row(device: Option<&str>) -> Said {
    match device {
        None => (Mark::Optional, "Chirp keeps the mic off. Voice modes can open it.".into()),
        Some(d) => (Mark::Ok, format!("{d} is open. Speak and watch the meter.")),
    }
}

/// The head of row `n`.
fn head(ui: &mut egui::Ui, n: usize, name: &str) {
    ui.add_space(5.0);
    ui.label(RichText::new(format!("{n}. {name}")).strong().size(15.0));
}

/// Emphasize the action when something needs attention.
fn row(ui: &mut egui::Ui, n: usize, name: &str, said: Said) {
    let (mark, text) = said;
    head(ui, n, name);
    let text = RichText::new(text);
    ui.add(egui::Label::new(if mark == Mark::Todo { text.strong() } else { text }).wrap());
}

impl SettingsWindow {
    /// A queued reconnect is not a result. The live rows show the outcome on each redraw.
    pub(super) fn retry_midi(&mut self, status: &EngineStatus) {
        self.retry_error = if !status.midi_enabled && self.engine.midi_refusal().is_none() {
            Some("MIDI is off in this window. Restart with MIDI enabled to play the synth.".into())
        } else {
            self.home.detect_again(&self.engine).err().map(|e| format!("Could not reconnect: {e}"))
        };
    }

    pub(super) fn retry_hint(&self, ui: &mut egui::Ui, status: &EngineStatus) {
        if status.port_override != self.draft.midi_port {
            let active = status.port_override.as_deref().unwrap_or("automatic detection");
            let selected = self.draft.midi_port.as_deref().unwrap_or("automatic detection");
            ui.small(format!("Detect again uses {active} for this session. This window shows {selected}."));
        }
        if let Some(why) = &self.retry_error {
            ui.colored_label(ui.visuals().error_fg_color, why);
        }
    }

    /// Why a check would still listen on the input from before the choice that shows here. Once that is
    /// saved the app waits for the new input by itself (`heard::changing_over`).
    fn synth_input_changes(&self) -> Option<String> {
        if self.draft.synth_input == self.base.synth_input {
            return None;
        }
        if self.saving.is_none() && self.tried.as_ref() == Some(&self.draft) {
            return Some("The input you chose is not saved, so the app still listens on the one before. The line under Done says why.".into());
        }
        Some(match &self.draft.synth_input {
            Some(i) => heard::changes_to(i.device.as_deref().unwrap_or("microAUDIO (22 or 722)"), i.channel),
            None => "The app is letting go of the input.".into(),
        })
    }

    /// The setup page.
    pub(super) fn setup(&mut self, ui: &mut egui::Ui) {
        let status = self.engine.status();
        let hub = self.home.hub().clone();
        let devices = self.devices.clone();
        let (synth, mic) = (hub.input(Role::Synth), hub.input(Role::Mic));
        ui.heading(RichText::new("Play your first note").strong());
        self.history_hint(ui);
        row(ui, 1, "The PS-3300", synth_row(&status, self.engine.midi_refusal().is_some()));
        row(ui, 2, "Multi-channel MIDI", mode_row(&status));
        self.retry_hint(ui, &status);
        if status.on_hardware() && ui.button("Detect again").on_hover_text(DETECT_HELP).clicked() {
            self.retry_midi(&status);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add_sized([CONTROL_WIDTH / 2.0, ACTION_HEIGHT], egui::Button::new(RichText::new("Done").strong())).clicked() {
                self.close_asked = true;
            }
            if ui.button("All settings").clicked() {
                self.view = View::All;
            }
            ui.label("Changes save automatically.");
        });
        if let Some((fine, words)) = &self.said {
            let color = if *fine { ui.visuals().text_color() } else { ui.visuals().error_fg_color };
            ui.add(egui::Label::new(RichText::new(words).color(color)).wrap());
        }

        ui.add_space(6.0);
        ui.separator();
        ui.heading(SOUND_AND_VOICE);
        let heard = synth.as_ref().filter(|i| i.is_live()).map(|i| (i.device.clone(), i.level_dbfs(METER_WINDOW_S)));
        let waiting = self.home.waiting();
        let waits = |role: Role| waiting.iter().find(|w| w.input == role.name()).map(|w| format!("Waiting for {}: {}.", w.device, w.why));
        let mic_waits = waits(Role::Mic);
        const SOUND: &str = "The synth's sound";
        let choosing = if let Some(says) = super::choose_synth_input(self.draft.synth_input.as_ref(), &waiting) {
            head(ui, 3, SOUND);
            super::choose_line(ui, &says)
        } else {
            let sound = sound_row(heard.as_ref().map(|h| h.0.as_str()), heard.as_ref().map(|h| h.1));
            row(ui, 3, SOUND, waits(Role::Synth).map_or(sound, |says| (Mark::Todo, says)));
            false
        };
        ui.horizontal(|ui| {
            let named = ui.label("Synth audio input").id;
            let picker = input_picker(ui, named, Role::Synth, &mut self.draft.synth_input, devices.as_deref());
            if choosing {
                super::open_list(&picker);
            }
            meter(ui, &self.home, Role::Synth);
            heard_return::button(ui, self.synth_input_changes());
        });
        heard_return::result(ui, false, false);
        let open = mic.as_ref().filter(|i| i.is_live()).map(|i| i.device.clone());
        row(ui, 4, "Microphone", mic_waits.map_or(mic_row(open.as_deref()), |says| (Mark::Todo, says)));
        ui.horizontal(|ui| {
            let named = ui.label("Microphone input").id;
            input_picker(ui, named, Role::Mic, &mut self.draft.mic_input, devices.as_deref());
            meter(ui, &self.home, Role::Mic);
        });
        let listening = match self.draft.echo_cancel.preset {
            EchoPreset::Headphones => "Use headphones with echo cancellation off.",
            EchoPreset::Auto => "Auto reduces echo when the microphone picks up the synth through your speakers.",
            _ => "Echo cancellation stays on for speakers.",
        };
        row(ui, 5, "Speakers or headphones", (Mark::Optional, listening.into()));
        echo_ui::preset_picker(ui, "setup", &mut self.draft.echo_cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Dir, harness, home, plain, wait_for_settings};
    use super::*;
    use egui_kittest::kittest::Queryable;
    use ps3300_midi::{Engine, EngineConfig};
    use std::time::{Duration, Instant};

    fn status() -> EngineStatus {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = engine.status();
        engine.shutdown();
        s
    }

    /// Each row's mark for what is there, and the words that say what to do. Seen failing with any
    /// open input counted as heard.
    #[test]
    fn each_row_says_what_it_found() {
        let mut s = status();
        s.connection = ConnectionStatus::Disconnected;
        assert_eq!((synth_row(&s, false).0, mode_row(&s).0), (Mark::Todo, Mark::Todo));
        s.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        s.mode_detected = false;
        assert_eq!((synth_row(&s, false).0, mode_row(&s).0), (Mark::Todo, Mark::Todo));
        assert!(mode_row(&s).1.contains("Not read yet"));
        s.mode_probe_error = Some(ps3300_midi::mode_probe::NO_EDIT_REPLY);
        assert!(mode_row(&s).1.contains("No identity or edit buffer reply"));
        s.midi_input_open = Some(false);
        assert!(mode_row(&s).1.contains("Output only"));
        s.midi_input_open = Some(true);
        s.mode_probe_error = Some("the synth stopped answering edit-buffer requests mid-probe");
        assert!(mode_row(&s).1.contains("stopped answering"));
        s.mode_probe_error = None;
        s.mode_detected = true;
        s.layout.multi_channel = false;
        assert!(mode_row(&s).1.contains("PROG 11"), "off says how to turn it on");
        assert!(mode_row(&s).1.contains("loses it"), "and that switching off costs an unstored sound");
        s.layout.multi_channel = true;
        assert_eq!(mode_row(&s).0, Mark::Ok);
        assert_eq!(sound_row(None, None).0, Mark::Todo);
        assert_eq!(sound_row(Some("microAUDIO 22"), Some(-70.0)).0, Mark::Todo);
        assert!(sound_row(Some("microAUDIO 22"), Some(-70.0)).1.contains("microAUDIO 22"));
        assert_eq!(sound_row(Some("microAUDIO 22"), Some(-20.0)).0, Mark::Ok);
        assert_eq!((mic_row(None).0, mic_row(Some("USB Mic")).0), (Mark::Optional, Mark::Ok));
    }

    /// Check the sound sends the player to this line for how to change the mode. Seen failing with the
    /// line as it was, which said that the modes may differ and gave no step.
    #[test]
    fn a_mode_that_may_differ_says_what_to_do() {
        let mut s = status();
        s.connection = ConnectionStatus::SingleChannelWarning { port_name: "PS-3300 MIDI 1".into() };
        s.mode_detected = true;
        for (multi, steps) in [(true, &["Detect again", "loses it", "Hold PANEL", "PROG 11", "PROG 16"][..]), (false, &["Detect again"][..])] {
            s.layout.multi_channel = multi;
            let (mark, says) = mode_row(&s);
            assert_eq!(mark, Mark::Todo);
            assert!(says.contains("may differ"), "{says}");
            for step in steps {
                assert!(says.contains(step), "{multi}: no {step} in: {says}");
            }
            assert_eq!(says.contains("PROG 11"), multi, "a synth that has the mode on is not switched off for it: {says}");
        }
    }

    #[test]
    fn retry_diagnostics_follow_the_live_port_and_reply() {
        let mut s = status();
        s.midi_enabled = true;
        s.connection = ConnectionStatus::Disconnected;
        s.available_ports = vec!["Rack DIN".into()];
        let missing = midi_help(&s).unwrap();
        assert!(missing.contains("not listed") && missing.contains("USB"));
        s.port_override = Some("PS-3300 SOUND".into());
        assert!(midi_help(&s).unwrap().contains("USB"));
        s.port_override = Some("Rack DIN".into());
        let listed = midi_help(&s).unwrap();
        assert!(listed.contains("not open") && !listed.contains("USB"));
        s.available_ports.clear();
        let missing = midi_help(&s).unwrap();
        assert!(missing.contains("Rack DIN") && missing.contains("not listed") && !missing.contains("USB"));
        assert!(!synth_row(&s, false).1.contains("USB"));
        s.connection = ConnectionStatus::Connected { port_name: "Rack DIN".into() };
        s.midi_input_open = Some(false);
        assert!(!midi_help(&s).unwrap().contains("USB"));
        s.midi_input_open = Some(true);
        s.mode_probe_error = Some(ps3300_midi::mode_probe::NO_EDIT_REPLY);
        let no_reply = midi_help(&s).unwrap();
        assert!(no_reply.contains("No identity") && !no_reply.contains("USB"));
        s.mode_detected = true;
        assert!(midi_help(&s).is_none());
    }

    #[test]
    fn retry_matches_the_open_endpoint_even_if_the_saved_choice_is_broad() {
        let mut s = status();
        s.midi_enabled = true;
        s.midi_input_open = Some(false);
        s.port_override = None;
        s.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI OUT".into() };
        let din = midi_help(&s).unwrap();
        assert!(!din.contains("KBD/KNOB") && din.contains("SOUND"));
        s.port_override = Some("PS-3300".into());
        s.connection = ConnectionStatus::Connected { port_name: "PS-3300 SOUND".into() };
        assert!(midi_help(&s).unwrap().contains("KBD/KNOB"));
        s.connection = ConnectionStatus::Disconnected;
        s.available_ports = vec!["PS-3300 SOUND".into()];
        let listed = synth_row(&s, false).1;
        assert!(listed.contains("All settings") && listed.contains("Detect again"));
    }

    #[test]
    fn retry_does_not_leave_a_pending_notice_or_hide_the_session_port() {
        let dir = Dir::new("session-port");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        engine.select_port(Some("Rack DIN".into())).unwrap();
        let mut h = plain(crate::app::MIN_WINDOW, SettingsWindow::new(home.clone(), engine.clone(), true));
        h.run_steps(8);
        h.get_by_label("Detect again").click();
        h.run_steps(6);
        assert!(h.query_by_label_contains("Reconnecting to read").is_none());
        assert!(h.query_by_label_contains("Detect again uses Rack DIN").is_some());
        assert!(h.query_by_label_contains("MIDI is off").is_some());
        // Only the displayed status changes. The engine stays offline even when it
        // accepts the command. A retry must not erase a save failure or claim a result.
        let mut enabled = engine.status();
        enabled.midi_enabled = true;
        let window = &mut h.state_mut().settings;
        window.said = Some((false, "Not saved".into()));
        window.retry_midi(&enabled);
        assert!(window.retry_error.is_none());
        assert_eq!(window.said, Some((false, "Not saved".into())));
        assert_eq!(home.saved().midi_port, None);
        engine.shutdown();
        window.retry_midi(&enabled);
        assert!(window.retry_error.as_ref().unwrap().contains("Could not reconnect"));
    }

    #[test]
    fn only_a_ps3300_identity_with_a_different_channel_suggests_changing_it() {
        let mut s = status();
        s.connection = ConnectionStatus::Connected { port_name: "PS-3300 SOUND".into() };
        s.mode_probe_error = Some(ps3300_midi::mode_probe::NO_EDIT_REPLY);
        s.layout.global_channel = 0;
        s.capabilities = Some(ps3300_midi::Capabilities {
            identity: "PS-3300".into(), is_ps3300: true, manufacturer: vec![0x42], family: 0xee, member: 1,
            version: [3, 0, 1, 0], raw_reply: vec![0xf0, 0x7e, 6, 6, 2, 0x42, 0x6e, 1, 1, 0, 3, 0, 1, 0, 0xf7],
            midi_mode: None, read_ms: 0,
        });
        assert!(mode_row(&s).1.contains("Global channel 7"));
        s.layout.global_channel = 6;
        assert!(mode_row(&s).1.contains("PS-3300 identified"));
        s.capabilities.as_mut().unwrap().is_ps3300 = false;
        assert!(mode_row(&s).1.contains("Another device"));
        s.connection = ConnectionStatus::Disconnected;
        assert!(midi_help(&s).is_none());
    }

    #[test]
    fn the_first_note_depends_on_the_connection() {
        let mut s = status();
        s.connection = ConnectionStatus::Disconnected;
        assert!(synth_row(&s, false).1.contains("MIDI is off"));
        assert!(synth_row(&s, true).1.contains("Waiting for MIDI access"));
        s.midi_enabled = true;
        let offline = synth_row(&s, false).1;
        assert!(offline.contains("USB") && offline.contains("audio output") && offline.contains("edit offline"));
        s.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        s.mode_detected = false;
        let waiting = synth_row(&s, false).1;
        assert!(waiting.contains("Detect again") && !waiting.contains("play a key"));
        s.mode_detected = true;
        assert_eq!(synth_row(&s, false).0, Mark::Ok);
        let connected = synth_row(&s, false).1;
        assert!(connected.contains("PS-3300 MIDI 1") && connected.contains("play a key on the PS-3300"));
        s.connection = ConnectionStatus::SingleChannelWarning { port_name: "PS-3300 MIDI 1".into() };
        assert!(synth_row(&s, false).1.contains("Detect again"));
    }

    /// Play from the keys does not start without it, so nobody may take it for something to skip. Seen
    /// failing with the row's and the heading's words from before.
    #[test]
    fn what_needs_the_synths_sound_is_said_and_it_is_not_called_optional() {
        let (mark, says) = sound_row(None, None);
        assert_eq!(mark, Mark::Todo);
        assert!(says.starts_with("Play from the keys, recording and measuring need this."), "{says}");
        assert!(SOUND_AND_VOICE.starts_with("For Play from the keys"), "{SOUND_AND_VOICE}");
    }

    #[test]
    fn the_meter_names_only_its_input() {
        assert!(sound_row(Some("Interface 2"), Some(-20.0)).1.contains("Signal detected on Interface 2"));
    }

    #[test]
    fn the_first_note_and_done_precede_optional_inputs_in_both_appearances() {
        for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
            let dir = Dir::new("setup-appearance");
            let (home, _writer) = home(&dir);
            let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let mut h = plain(size, SettingsWindow::at_launch(home, engine.clone()));
            // The harness fixes its appearance to dark by default.
            h.ctx.set_theme(egui::ThemePreference::System);
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                h.input_mut().system_theme = Some(theme);
                h.run_steps(5);
                assert_eq!(h.ctx.theme(), theme);
                let done = h.get_by_label("Done").rect();
                let optional = h.get_by_label(SOUND_AND_VOICE).rect();
                let first = h.get_by_label_contains("MIDI is off in this window.").rect();
                assert!(first.bottom() < done.top());
                assert!(h.query_by_label("Play the demo synth").is_none());
                assert!(done.bottom() < optional.top());
                assert!(optional.bottom() < h.get_by_role_and_label(egui::accesskit::Role::Label, "Synth audio input").rect().top());
                let last = h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Echo cancelling").rect();
                assert!(last.bottom() < (size[1] + HEIGHT) / 2.0);
            }
            engine.shutdown();
        }
    }

    /// At a first launch the window opens on the setup page, its All settings button goes to the
    /// settings and Set up comes back, and Done closes it. Seen failing with the launch opening on
    /// the settings, and with Done closing nothing.
    #[test]
    fn a_first_launch_opens_on_setup() {
        let dir = Dir::new("setup");
        let (home, _w) = home(&dir);
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::at_launch(home.clone(), engine.clone()));
        h.run_steps(4);
        assert!(h.query_by_label("1. The PS-3300").is_some() && h.query_by_label("Assistant port").is_none());
        h.get_by_label("All settings").click();
        h.run_steps(4);
        assert!(h.query_by_label("1. The PS-3300").is_none() && h.get_all_by_label("Assistant port").count() >= 1);
        h.get_by_label("Set up").click();
        h.run_steps(4);
        h.get_by_label("Done").click();
        h.run_steps(4);
        wait_for_settings(&mut h);
        assert!(h.query_by_label("1. The PS-3300").is_none(), "closed");
        assert!(home.path().exists(), "Done keeps a file, so the next launch is no first launch");
        engine.shutdown();
    }

    /// The rows of inputs the app waits for say so, and Done stays in the page at the smallest
    /// window. Seen failing with the waits left out of the rows. With the synth input left to the app
    /// the row says what to choose first, and All settings says it too; with an input chosen by name
    /// it waits for that one. Seen failing with `choose_synth_input` giving nothing.
    #[test]
    fn a_missing_input_is_waited_for_in_its_row() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let home = crate::snapshot_tests::wait_for_inputs(&engine, "setup");
        let size = crate::app::MIN_WINDOW;
        let mut h = plain(size, SettingsWindow::new(home, engine.clone(), true));
        h.state_mut().settings.view = View::Setup;
        h.run_steps(8);
        const CHOOSE: &str = "Choose the input your synth is plugged into. Automatic waits for microAUDIO (22 or 722): ";
        for label in [CHOOSE, "Waiting for SM7dB USB: "] {
            assert_eq!(h.get_all_by_label_contains(label).count(), 1, "{label}");
            assert!(h.get_by_label_contains(label).rect().bottom() < (size[1] + HEIGHT) / 2.0, "{label}");
        }
        let (done, bottom) = (h.get_by_label("Done").rect().bottom(), (size[1] + HEIGHT) / 2.0);
        assert!(done + 8.0 <= bottom, "{done} against the page's bottom at {bottom}");
        h.state_mut().settings.view = View::All;
        h.run_steps(8);
        assert_eq!(h.get_all_by_label_contains(CHOOSE).count(), 1);
        h.snapshot("settings_min_window_no_input");
        let waiting = h.state().settings.home.waiting();
        let named = ps3300_core::settings::AudioInput { device: Some("Desk 4".into()), channel: 1 };
        assert_eq!((super::super::choose_synth_input(Some(&named), &waiting), super::super::choose_synth_input(None, &waiting)), (None, None));
        engine.shutdown();
    }

    /// A click on the line that says to choose the synth's input opens the list of inputs under its picker,
    /// in Set up and in Settings. Seen failing with `open_list` doing nothing.
    #[test]
    fn the_line_on_a_missing_input_opens_the_list() {
        use egui::accesskit::Role;
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        for view in [View::Setup, View::All] {
            let home = crate::snapshot_tests::wait_for_inputs(&engine, "setup-list");
            let mut h = plain(crate::app::DEFAULT_WINDOW, SettingsWindow::new(home, engine.clone(), true));
            h.state_mut().settings.view = view;
            h.run_steps(8);
            // The list's own choice, not the picker, which shows the same words.
            const CHOICE: &str = "Automatic (microAUDIO)";
            assert!(h.query_by_role_and_label(Role::Button, CHOICE).is_none(), "{view:?}: the list is closed");
            h.get_by_label_contains("Choose the input your synth is plugged into.").click();
            h.run_steps(4);
            let choice = h.get_by_role_and_label(Role::Button, CHOICE).rect();
            let picker = h.get_by_role_and_label(Role::ComboBox, "Synth audio input").rect();
            assert!((choice.left() - picker.left()).abs() < 20.0 && choice.top() > picker.bottom(), "{view:?}: {choice:?} under {picker:?}");
        }
        engine.shutdown();
    }

    /// Set up and Settings are as wide as they are meant to be whatever the inputs are called: a row
    /// wider than the page pushes the frame past the title bar and its close button. Seen failing with
    /// the picker as wide as its text and the meter 170 points wide, as they were.
    #[test]
    fn no_input_s_name_widens_the_window() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
            let mut widths = Vec::new();
            for device in [None, Some("Desk 4"), Some("A Very Long Name For A Desktop Audio Interface, Inputs 1 to 18")] {
                for view in [View::Setup, View::All] {
                    let home = crate::snapshot_tests::wait_for_inputs(&engine, "setup-wide");
                    let mut h = plain(size, SettingsWindow::new(home, engine.clone(), true));
                    let window = &mut h.state_mut().settings;
                    window.view = view;
                    window.draft.synth_input = Some(ps3300_core::settings::AudioInput { device: device.map(Into::into), channel: 16 });
                    window.tried = Some(window.draft.clone());
                    h.run_steps(8);
                    let frame = h.ctx.memory(|m| m.area_rect(egui::Id::unique("settings-window"))).expect("the window is open");
                    if view == View::Setup {
                        let check = h.get_by_label("Check the sound").rect().right();
                        assert!(check <= frame.right() - 6.0, "{device:?} at {size:?}: Check the sound ends at {check} in {frame:?}");
                    }
                    widths.push((frame.width(), view, device));
                }
            }
            let meant = super::super::WINDOW_SIZE.x.min(size[0] - 40.0);
            for (width, view, device) in &widths {
                assert!((width - meant).abs() < 1.0, "{view:?} with {device:?} at {size:?} is {width} wide, not {meant}: {widths:?}");
            }
        }
        engine.shutdown();
    }

    /// The synth's sound arrives again right before the last draw, stamped an hour ahead. A draw can
    /// take longer than an input may be silent before it counts as gone, and the page then says
    /// Connect. Seen failing with the sound stamped now and 2.2 s of sleep before the last draw.
    fn snapshot(size: [f32; 2], name: &str) {
        let dir = Dir::new(name);
        let (mut h, mut w) = harness(size, &dir);
        h.state_mut().settings.view = View::Setup;
        h.run_steps(7);
        w.push_block(std::iter::repeat_n(0.25, 24_000), None, Instant::now() + Duration::from_secs(3600));
        h.step();
        for label in ["1. The PS-3300", "2. Multi-channel MIDI", "3. The synth's sound", "4. Microphone", "5. Speakers or headphones", "Done", "All settings"] {
            assert!(h.query_by_label(label).is_some(), "{label}");
        }
        // Done is in the page without scrolling, at both sizes; the page is centred.
        let (done, bottom) = (h.get_by_label("Done").rect().bottom(), (size[1] + HEIGHT) / 2.0);
        assert!(done + 8.0 <= bottom, "{done} against the page's bottom at {bottom}");
        h.snapshot(name);
    }

    #[test]
    fn snapshot_setup_min_window() {
        snapshot(crate::app::MIN_WINDOW, "setup_min_window");
    }

    #[test]
    fn snapshot_setup_default_window() {
        snapshot(crate::app::DEFAULT_WINDOW, "setup_default_window");
    }
}
