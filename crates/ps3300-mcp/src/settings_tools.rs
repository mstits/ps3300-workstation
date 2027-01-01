//! The saved settings (`ps3300_core::settings`) while the program runs: the file's home, how a
//! change is checked, saved and put into effect, and the tools get_settings, set_settings and
//! list_audio_inputs, on their own router (`settings_router`).
//!
//! The process has one home. The program installs it ([`install`]) before it starts any mode, so
//! the window, `--headless` and `--mcp-stdio`'s own engine all answer from the same file; a test
//! gives an engine a home of its own ([`attach`]).
//!
//! The window and agents change the same file. Each change is one read, edit and write under the
//! home's lock, and it carries only the keys its caller changed, laid onto the file as it is at
//! that moment, so one side's save never puts back a value the other side changed a moment before.
//!
//! A change to the MIDI port, the Global channel, the synth input, the microphone, the call output
//! or the presets folder takes effect at once: the engine reconnects, moves to the new channel
//! after releasing what held notes on the old one, the audio hub switches the input
//! (`AudioHub::switch`, which can wait up to its open timeout, so neither the window nor a tool
//! calls this on a thread that must not wait), the hub starts, keeps or stops the call output
//! (`AudioHub::start_call`, which can wait as long), or the one preset library the window and the
//! server share moves to the new folder.
//! The rest is saved for the next launch. A refusal or a failure is logged with what was asked
//! and why.
//!
//! An agent may change what decides how the synth is reached and heard. The assistant port, the tool
//! list, the disk budget, the presets folder and the save folders widen what agents may do or
//! where the program writes, so only the window changes them. The speaker saver is never saved
//! and is set in the window for each run.
//!
//! An input that is wished for and not there opens by itself once it is ([`inputs`]).

pub mod inputs;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use ps3300_audio::call::{self, CallConfig, CallDevices};
use ps3300_audio::hub::{self, AudioHub, InputDevice, Opener, PREFERRED_INPUT, Role, Switched};
use ps3300_core::preset::PresetLibrary;
use ps3300_core::settings::{
    self, Applies, AudioInput, CallOutput, ChangedBy, EchoCancel, EchoLearning, EchoPreset, Flags, MidiMode, Settings, SingChords, SingKey,
    SingMeter, SingPitch, VocoderCharacter,
};
use ps3300_core::strike::Sloppy;
use ps3300_core::voice_mix::{self, Like, Tone, VoiceMix};
use ps3300_midi::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Ps3300McpServer, Use, fail, ok};

pub mod stage_voice;

/// get_settings's description.
pub const GET_SETTINGS: &str = "Read saved and running MIDI, audio, Call, assistant and storage settings, launch overrides, \
    window-only controls and when changes apply. Includes current Call routing, Sing key and Chirp character. \
    stage_vocoder lists Stage voices, dial settings, active effect controls and exact shortcut matches. \
    Its monitor shows the last checked local output and any recent callback, separately from Call. \
    Use preview_voice to compare a named shortcut such as Chrome Choir with the current controls. \
    Silent and read-only, even during a performance.";

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetSettingsParams {
    /// Optional Stage Vocoder shortcut from stage_vocoder.voices. Returns its cue, target and changes.
    /// Omit to list names. Never applies the shortcut or recalls a saved voice.
    #[serde(default)]
    pub preview_voice: Option<String>,
}

/// set_settings's description.
pub const SET_SETTINGS: &str = "Change and save settings. Give only the keys to change. The MIDI port, Global \
    channel (1-16, as set on the synth), echo cancelling and call output (the synth played to a device a video call \
    hears, never one the hub reads) apply at once. MIDI mode applies at the next launch. A new Global channel first \
    releases the notes still sounding on the old one. Only the window can change the assistant port, tool list, both \
    inputs, mic track, Vocoder and loop output, disk budget, presets folder, save folders and speaker saver. Needs \
    control of the synth, as an edit does.";

/// list_audio_inputs's description.
pub const LIST_AUDIO_INPUTS: &str = "List audio inputs and channel counts. For the open synth and mic, report device, \
    channel, sample rate, activity and level over the last half second in dBFS. List Call destinations, output state \
    and call_driver (ready, not_loaded or missing). Check private, last_buffer_muted and inputs_changed. \
    direct_mic_gain and vocoder_mix describe live feeds. loop_mix can include recorded speech and remains attached \
    after Clear. voice_mix is a setting. Opens nothing and changes nothing.";

/// How far back list_audio_inputs reads an open input's level.
const LEVEL_WINDOW_S: f32 = 0.5;

/// The keys only the window changes, each with what it is, for set_settings's refusal.
const WINDOW_ONLY: [(&str, &str); 10] = [
    ("synth_input", "the synth input"),
    ("mic_input", "the microphone"),
    ("record_mic", "the microphone track"),
    // Vocoder speaks the words the microphone hears, so only the person picks where they are heard.
    ("vocoder_output", "Vocoder and loop output, under Audio in Settings"),
    ("mcp_port", "the assistant port"),
    ("tool_profile", "the tool list"),
    ("disk_budget_mb", "the disk budget"),
    ("presets_dir", "the presets folder"),
    ("save_dirs", "the save folders"),
    ("speaker_saver", "the speaker saver, which is never saved"),
];

/// Lists the input devices; [`hub::input_device_list`] outside tests.
pub type DeviceList = dyn Fn() -> Vec<InputDevice> + Send + Sync;

/// The folder a Presets folder setting names: its own folder, or with none the one the program
/// finds beside itself.
pub type PresetsFolder = dyn Fn(Option<&Path>) -> PathBuf + Send + Sync;

/// What a settings home acts on besides the engine.
#[derive(Clone)]
pub struct Reach {
    /// The hub whose inputs the synth input and microphone settings switch.
    pub hub: Arc<AudioHub>,
    /// Opens an input for a switch ([`hub::HubInput::open`] outside tests).
    pub open: Arc<Opener>,
    /// Lists the input devices.
    pub list: Arc<DeviceList>,
    /// Where a Presets folder setting points the library.
    pub presets: Arc<PresetsFolder>,
}

impl Reach {
    /// The process's own audio hub and this machine's devices, with `presets` naming the library
    /// folder.
    pub fn devices(presets: Arc<PresetsFolder>) -> Self {
        Self { hub: AudioHub::global(), open: Arc::new(hub::HubInput::open), list: Arc::new(hub::input_device_list), presets }
    }
}

/// Where the settings live for this run, and what a change acts on.
pub struct SettingsHome {
    path: PathBuf,
    /// The file as it was read at launch.
    at_launch: Settings,
    /// Whether there was a file at launch. The window opens its Settings at a launch with none.
    found: bool,
    /// The keys a launch flag holds for this run. A change put into effect while the program runs
    /// takes its key off: the person's latest choice is what runs.
    flagged: Mutex<Vec<&'static str>>,
    /// One read, edit and write of the file at a time.
    order: Mutex<()>,
    /// What runs now: the file with this run's flags over it, then every change made since.
    running: Mutex<Settings>,
    reach: Reach,
    /// The one preset library of the process: the window and every server hold clones of it, so
    /// a move of the folder reaches them all.
    library: PresetLibrary,
    /// Finds and opens the call output's device: this machine's, or a test's.
    call_devices: Mutex<Arc<CallDevices>>,
    /// The test fixture holds the synth input under `AudioHub::opening`.
    #[cfg(test)]
    demo: Mutex<Option<crate::demo::Demo>>,
    /// Which input each role should have, and the looking for one that is not there.
    inputs: inputs::Inputs,
}

/// What a change did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changed {
    /// The keys whose saved value changed.
    pub saved: Vec<&'static str>,
    /// For each key that applies now: what was done, or why it was not.
    pub applied: Vec<(&'static str, Result<String, String>)>,
    /// The keys saved for the next launch.
    pub next_launch: Vec<&'static str>,
}

impl SettingsHome {
    /// The home for the file at `path`: read leniently (each key dropped is logged, naming it and
    /// why), with this run's `flags` over it, and the preset library in the folder that gives. A
    /// file that cannot be read leaves the defaults and is logged; it is not written until a change
    /// is saved.
    pub fn load(path: PathBuf, flags: &Flags, reach: Reach) -> Arc<Self> {
        let (file, found) = read_logged(&path);
        let running = file.with_flags(flags);
        let flagged = flags.keys();
        if !flagged.is_empty() {
            tracing::info!("settings: launch flags set {} for this run; the file keeps its own values", flagged.join(", "));
        }
        let library = PresetLibrary::new((reach.presets)(running.presets_dir.as_deref()));
        let home = Arc::new(Self {
            path,
            at_launch: file,
            found,
            flagged: Mutex::new(flagged),
            order: Mutex::new(()),
            inputs: inputs::Inputs::new(running.synth_input.clone()),
            running: Mutex::new(running),
            reach,
            library,
            call_devices: Mutex::new(CallDevices::system()),
            #[cfg(test)]
            demo: Mutex::new(None),
        });
        let wishes = Arc::downgrade(&home);
        home.reach.hub.set_wished_synth(Arc::new(move |device, channel| wishes.upgrade().is_none_or(|h| h.inputs.may_fill(device, channel))));
        home
    }

    #[cfg(test)]
    fn in_demo(&self) -> bool {
        self.demo.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    #[cfg(test)]
    fn start_demo(&self, engine: &Engine) -> Result<(), String> {
        let _order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        let _one = self.reach.hub.opening();
        if self.in_demo() {
            return Ok(());
        }
        let demo = crate::demo::Demo::start(engine, &self.reach.hub, self.call_devices())?;
        *self.demo.lock().unwrap_or_else(|e| e.into_inner()) = Some(demo);
        Ok(())
    }

    #[cfg(test)]
    fn stop_demo(&self, engine: &Engine) {
        let _order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        {
            let _one = self.reach.hub.opening();
            let Some(demo) = self.demo.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
            demo.stop(engine);
            self.reach.hub.close(Role::Synth);
        }
        if let Some(want) = self.inputs.wished(Role::Synth)
            && let Err(e) = self.switch(Role::Synth, Some(&want))
        {
            tracing::info!("audio hub: no synth input after the demo ({e}); it opens when its device is there");
        }
    }

    /// Find and open call output devices through `devices` from now on, in place of this
    /// machine's: a test's fixed list and synthetic outputs.
    pub fn set_call_devices(&self, devices: Arc<CallDevices>) {
        let mut route = self.call_devices.lock().unwrap_or_else(|e| e.into_inner());
        if !Arc::ptr_eq(&route, &devices) {
            self.reach.hub.cancel_timing();
            *route = devices;
        }
    }

    /// What finds and opens output devices now.
    pub(crate) fn call_devices(&self) -> Arc<CallDevices> {
        self.call_devices.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The output devices the call output may play to.
    pub fn output_devices(&self) -> Vec<call::OutputDevice> {
        let devices = self.call_devices.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (devices.list)()
    }

    /// The output macOS uses.
    pub fn default_output(&self) -> Option<String> {
        (self.call_devices().default)()
    }

    /// Whether the PS-3300 Call driver's bundle is installed, as the call devices see it.
    pub fn driver_installed(&self) -> bool {
        let devices = self.call_devices.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (devices.installed)()
    }

    /// Put `c` into effect on the hub: start, keep with new levels, or stop. One that does not
    /// start while none plays starts later, once its device and the synth input are there.
    fn call(&self, c: &CallOutput) -> Result<String, String> {
        self.inputs.choose_call(c);
        let _one = self.reach.hub.opening();
        if !c.on {
            self.reach.hub.stop_call("the setting is off");
            return Ok("off".into());
        }
        let devices = self.call_devices.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let config = CallConfig { device: c.device.clone(), voice_mix: c.voice_mix, level: c.level };
        let done = self.reach.hub.start_call(&config, devices).map(|what| {
            let status = self.reach.hub.call_status();
            if status.private {
                format!("muted · {what}")
            } else if status.last_buffer_muted || status.inputs_changed || !status.live {
                format!("waiting for audio · {what}")
            } else if status.level <= 0. {
                format!("level at zero · {what}")
            } else {
                format!("playing to {what}")
            }
        });
        if done.is_err() && self.reach.hub.call_output().is_none() {
            self.inputs.call_waits();
        }
        done
    }

    /// The file as it was read at launch (the defaults when there was none).
    pub fn at_launch(&self) -> &Settings {
        &self.at_launch
    }

    /// Whether there was a settings file at launch.
    pub fn found_at_launch(&self) -> bool {
        self.found
    }

    /// The home the program uses: the file under the user's data folder, the process's audio hub
    /// and this machine's devices, and `presets` naming the library folder.
    pub fn for_user(flags: &Flags, presets: Arc<PresetsFolder>) -> Arc<Self> {
        let path = settings::default_path().unwrap_or_else(|| PathBuf::from(settings::FILE_NAME));
        Self::load(path, flags, Reach::devices(presets))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Use the same storage location as the settings selected at launch.
    /// A bare settings filename means the platform has no data directory.
    pub fn data_dir(&self) -> Option<&Path> {
        self.path.parent().filter(|p| p.is_absolute())
    }

    /// The keys a launch flag holds for this run.
    pub fn flagged(&self) -> Vec<&'static str> {
        self.flagged.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The settings as saved now (read again, so a change from the other side shows).
    pub fn saved(&self) -> Settings {
        read_logged(&self.path).0
    }

    /// What runs now.
    pub fn running(&self) -> Settings {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn hub(&self) -> &Arc<AudioHub> {
        &self.reach.hub
    }

    /// The process's preset library: a clone that moves with every other when the Presets folder
    /// changes.
    pub fn library(&self) -> PresetLibrary {
        self.library.clone()
    }

    /// The input devices this machine offers.
    pub fn devices(&self) -> Vec<InputDevice> {
        (self.reach.list)()
    }

    /// Write the file as it reads now when there is none, so the next launch is no first launch:
    /// the window does this when the person closes the Settings it opened at a first launch, the
    /// defaults then being what they saw. True when it wrote the file.
    pub fn keep_file(&self) -> Result<bool, String> {
        let _order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        if self.path.exists() {
            return Ok(false);
        }
        let now = self.saved();
        settings::save(&self.path, &now).inspect_err(|e| tracing::warn!("settings not kept: {e}"))?;
        tracing::info!("settings: {} written with the settings in use", self.path.display());
        Ok(true)
    }

    /// Reconnect `engine` to the MIDI port in use, so it reads the synth's MIDI mode again.
    pub fn detect_again(&self, engine: &Engine) -> Result<(), String> {
        tracing::info!("settings: reconnecting to read the synth's MIDI mode again");
        engine.reconnect_port().inspect_err(|e| tracing::warn!("settings: reconnect refused: {e}"))
    }

    /// Change the settings by `edit`, save them and put what applies now into effect on `engine`,
    /// the audio hub and the preset library. `who` names the caller in the log. The file is read,
    /// edited and written under one lock; a value that fails its check, or a presets folder that
    /// does not exist, refuses the whole change and saves nothing. A live step that fails (a
    /// device that does not open) leaves that part as it was, says why, and keeps the saved value,
    /// which the next launch tries again; an input is opened as soon as it is there ([`inputs`]).
    pub fn change(&self, engine: &Engine, who: &str, edit: impl FnOnce(&mut Settings)) -> Result<Changed, String> {
        self.change_if(engine, who, |s| {
            edit(s);
            Ok(())
        })
    }

    /// [`Self::change`] by an edit that may refuse what it finds in the file, such as a voice
    /// that is not there: nothing is saved then.
    pub fn change_if(&self, engine: &Engine, who: &str, edit: impl FnOnce(&mut Settings) -> Result<(), String>) -> Result<Changed, String> {
        self.change_checked(engine, who, edit, || Ok(()))
    }

    pub(crate) fn change_checked(
        &self, engine: &Engine, who: &str, edit: impl FnOnce(&mut Settings) -> Result<(), String>,
        publish: impl FnOnce() -> Result<(), String>,
    ) -> Result<Changed, String> {
        let _order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        let before = match settings::load(&self.path) {
            Ok(l) => l.settings,
            Err(e) => {
                tracing::warn!("settings change by {who} refused: {e}");
                return Err(e);
            }
        };
        let mut after = before.clone();
        if let Err(e) = edit(&mut after) {
            tracing::warn!("settings change by {who} refused: {e}");
            return Err(e);
        }
        let saved = changed_keys(&before, &after);
        if saved.is_empty() {
            return Ok(Changed::default());
        }
        if saved.contains(&"presets_dir")
            && let Some(dir) = after.presets_dir.as_deref().filter(|d| !d.is_dir())
        {
            let why = format!("presets_dir {:?} is not an existing folder", dir.display().to_string());
            tracing::warn!("settings change by {who} refused: {why}");
            return Err(why);
        }
        if let Err(e) = settings::save_if(&self.path, &after, publish) {
            tracing::warn!("settings change by {who} refused: {e}");
            return Err(e);
        }
        // A change followed by Undo is still an interruption. Invalidate
        // under the save order, even if the opener has not returned yet.
        // On timing's own successful save this just mutes its finished stream.
        if saved.iter().any(|k| matches!(*k, "vocoder_output" | "output_delays_ms" | "mic_input" | "synth_input")) {
            self.reach.hub.cancel_timing();
        }
        // Publish the two halves of a monitor change together, before any
        // device work. Retire pending opens before readers see either
        // value. Invalidation only gates the stream, no device operations.
        if saved.contains(&"hear_vocoder") || saved.contains(&"vocoder_output") {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if saved.contains(&"hear_vocoder") {
                running.hear_vocoder = after.hear_vocoder;
            }
            if saved.contains(&"vocoder_output") {
                running.vocoder_output.clone_from(&after.vocoder_output);
            }
            self.reach.hub.invalidate_vocoder_monitor(running.hear_vocoder);
        }
        tracing::info!("settings: {who} saved {}", saved.join(", "));
        let mut out = Changed { saved: saved.clone(), ..Default::default() };
        for key in saved {
            let Some(field) = settings::field(key) else { continue };
            if field.applies == Applies::NextLaunch {
                out.next_launch.push(key);
                continue;
            }
            let done = self.apply(engine, key, &after);
            match &done {
                Ok(what) => tracing::info!("settings: {key} now {what}"),
                Err(why) => tracing::warn!("settings: {key} saved but not in effect: {why}"),
            }
            out.applied.push((key, done));
        }
        Ok(out)
    }

    /// Whether a microphone is open and delivering; an unplugged one is not.
    pub fn mic_is_live(&self) -> bool {
        self.reach.hub.input(Role::Mic).is_some_and(|i| i.is_live())
    }

    /// Open the microphone a voice mode is about to read: the one Settings names, or with none
    /// named the system input ([`hub::voice_input`]), which is then saved as the setting. A named microphone
    /// that does not open is never swapped for another, so the choice in Settings stands. Opening
    /// a device can take seconds. Returns what was opened.
    pub fn open_mic(&self, engine: &Engine) -> Result<String, String> {
        let now = self.saved();
        let done = match &now.mic_input {
            Some(_) => self.apply(engine, "mic_input", &now),
            None => {
                let c = self.change(engine, "a voice mode", |s| s.mic_input = Some(AudioInput { device: None, channel: 1 }))?;
                c.applied.into_iter().next().map_or_else(|| Err("the setting did not change".into()), |(_, done)| done)
            }
        };
        match &done {
            Ok(what) => tracing::info!("microphone opened for a voice mode: {what}"),
            Err(why) => tracing::warn!("microphone not opened for a voice mode: {why}"),
        }
        done.map_err(|why| format!("the microphone did not open ({why}). Pick another in Settings"))
    }

    /// Put `key`'s value from `now` into effect, and into what runs.
    fn apply(&self, engine: &Engine, key: &str, now: &Settings) -> Result<String, String> {
        let done = match key {
            "midi_port" => engine.select_port(now.midi_port.clone()).map(|()| match &now.midi_port {
                Some(p) => format!("{p:?}; the engine reconnects to it"),
                None => "found by name (PS-3300); the engine reconnects".into(),
            }),
            "global_channel" => engine
                .set_global_channel(now.global_channel.saturating_sub(1))
                .map(|()| format!("{}; what held notes was released on the old channel", now.global_channel)),
            #[cfg(test)]
            "synth_input" if self.in_demo() => {
                self.inputs.choose(Role::Synth, now.synth_input.as_ref());
                Ok("saved; the demo synth plays now, and this input opens once it stops".into())
            }
            "synth_input" => self.switch(Role::Synth, now.synth_input.as_ref()),
            "mic_input" => self.switch(Role::Mic, now.mic_input.as_ref()),
            // A running voice mode reads it from what runs, four times a second.
            "echo_cancel" => Ok(match now.echo_cancel.runs() {
                (None, ..) => "on while the mic hears the synth".into(),
                (Some(0), ..) => "off".into(),
                (Some(pct), ms, _) => format!("taking out {pct}% of the synth, echoes up to {ms} ms"),
            }),
            "sing_chords" => Ok(format!("{}; a Sing running from the window's Stage takes it now, any other when it next starts", now.sing_chords.label())),
            "sing_pitch" => Ok(format!("{}; a Sing running from the window's Stage takes it now, any other when it next starts", now.sing_pitch.label())),
            "call_output" => self.call(&now.call_output),
            "sing_key" => Ok(format!("{}; a Sing running from the window's Stage takes it now, any other when it next starts", now.sing_key.label())),
            "sing_meter" => Ok(format!("{}; a Sing running from the window's Stage takes it now, any other when it next starts", now.sing_meter.label())),
            "talkbox_panels" => Ok(format!(
                "{} panel(s); a Talkbox running from the window's Stage takes it now, any other when it next starts",
                now.talkbox_panels
            )),
            "sloppy" => Ok(format!(
                "{}; a mode running from the window's Stage takes it now, any other when it next starts",
                if now.sloppy.on { format!("on at {}%, seed {}", now.sloppy.amount_pct, now.sloppy.seed) } else { "off: every mode plays exact".into() }
            )),
            "stage_character" => Ok(format!(
                "{}; Chirp running from the window's Stage takes it now, with a new phrase, any other when it next starts",
                now.stage_character
            )),
            "record_mic" => Ok(format!(
                "{}; the window's next Record or Keep last minute takes it",
                if now.record_mic { "the synth and the microphone, a file each" } else { "the synth alone" }
            )),
            // A running Vocoder's watcher reads it from what runs, four times a second.
            "hear_vocoder" => Ok(format!(
                "Local Vocoder monitoring {}. Check stage_vocoder.monitor in get_settings for the current output.",
                if now.hear_vocoder { "requested" } else { "switched off" }
            )),
            "vocoder_output" => Ok(match &now.vocoder_output {
                Some(d) => format!("Vocoder and loop output set to {d}, with the macOS output as fallback if absent"),
                None => "Vocoder and loop output set to the macOS default".into(),
            }),
            // The looper's watcher reads both from what runs, twenty times a second.
            "loop_level_db" => Ok(format!("the loop plays at {} dB", now.loop_level_db)),
            "output_delays_ms" => Ok(match now.output_delays_ms.iter().map(|(n, ms)| format!("{n} {ms} ms")).collect::<Vec<_>>() {
                names if names.is_empty() => "no output's delay is kept".into(),
                names => format!("the loop is read ahead by {}", names.join(", ")),
            }),
            "vocoder_character" | "vocoder_mix" => Ok(format!(
                "{}; a Vocoder running from the window's Stage takes it now, any other when it next starts",
                voice_mix::called(&now.vocoder_voices, now.voice())
            )),
            "vocoder_voices" => Ok(match now.vocoder_voices.iter().map(|v| v.name.as_str()).collect::<Vec<_>>() {
                names if names.is_empty() => "none kept".into(),
                names => format!("kept: {}", names.join(", ")),
            }),
            "presets_dir" => {
                let dir =(self.reach.presets)(now.presets_dir.as_deref());
                self.library.move_to(&dir);
                Ok(format!("{}; the window and agents list, load and save presets there", dir.display()))
            }
            other => Err(format!("{other} does not apply while the program runs")),
        };
        if done.is_ok() {
            let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            match key {
                "midi_port" => running.midi_port.clone_from(&now.midi_port),
                "global_channel" => running.global_channel = now.global_channel,
                "synth_input" => running.synth_input.clone_from(&now.synth_input),
                "mic_input" => running.mic_input.clone_from(&now.mic_input),
                "echo_cancel" => running.echo_cancel = now.echo_cancel,
                "sing_chords" => running.sing_chords = now.sing_chords,
                "sing_pitch" => running.sing_pitch = now.sing_pitch,
                "sing_key" => running.sing_key = now.sing_key,
                "sing_meter" => running.sing_meter = now.sing_meter,
                "talkbox_panels" => running.talkbox_panels = now.talkbox_panels,
                "sloppy" => running.sloppy = now.sloppy,
                "stage_character" => running.stage_character.clone_from(&now.stage_character),
                "record_mic" => running.record_mic = now.record_mic,
                "hear_vocoder" | "vocoder_output" => {} // Published together by change_checked.
                "loop_level_db" => running.loop_level_db = now.loop_level_db,
                "output_delays_ms" => running.output_delays_ms.clone_from(&now.output_delays_ms),
                // One voice: a reader between the two would find neither the old nor the new.
                "vocoder_character" | "vocoder_mix" => (running.vocoder_character, running.vocoder_mix) = (now.vocoder_character, now.vocoder_mix),
                "vocoder_voices" => running.vocoder_voices.clone_from(&now.vocoder_voices),
                "call_output" => running.call_output.clone_from(&now.call_output),
                "presets_dir" => running.presets_dir.clone_from(&now.presets_dir),
                _ => {}
            }
            self.flagged.lock().unwrap_or_else(|e| e.into_inner()).retain(|k| *k != key);
        }
        done
    }

    /// Point `role` at `input`, or empty it for `None`. That is what the role should have from now
    /// on, so one that does not open now opens when its device is there ([`inputs`]).
    fn switch(&self, role: Role, input: Option<&AudioInput>) -> Result<String, String> {
        let had = self.inputs.choose(role, input);
        let _one = self.reach.hub.opening();
        let device = input.map(|i| self.device_for(role, i, had)).transpose()?;
        let want = input.map(|i| (device.as_ref().map(|d| d.name.as_str()), i.channel.saturating_sub(1)));
        let now = match self.reach.hub.switch(role, want, &*self.reach.open)? {
            Switched::Kept(i) => {
                self.inputs.chosen_is_open(role, &i, device.as_ref());
                format!("{} channel {} (already open)", i.device, i.channel + 1)
            }
            Switched::Opened(i) => {
                self.inputs.chosen_is_open(role, &i, device.as_ref());
                format!("{} channel {} at {} Hz", i.device, i.channel + 1, i.sample_rate)
            }
            Switched::Closed => return Ok("off".into()),
        };
        // A device the person or an agent names is used; one that looks wrong is said, here and in
        // the log.
        let status = self.reach.hub.call_status();
        Ok([self.reach.hub.synth_input_note(), status.loop_note].into_iter().flatten().fold(now, |now, note| format!("{now}. Warning: {note}")))
    }

    /// The device to open for `want`. `had` is the one it was open on, when it is the same choice:
    /// that one, or none while it is away. Only a microphone with no name may then be another,
    /// since a voice mode was just started and any will do. A name in the settings stands for the
    /// listed device [`hub::named`] finds, whatever is open now; one not listed is given on as it
    /// is, for the opening to say why it fails.
    ///
    /// With no name the synth input is the microAUDIO, as at launch: the system input is a
    /// microphone, and as the synth input the level guard would watch the room. A microphone with
    /// no name is an input that is not the synth's, or a voice mode would hear the synth.
    fn device_for(&self, role: Role, want: &AudioInput, had: Option<inputs::Had>) -> Result<inputs::Had, String> {
        let live = self.reach.hub.input(role).filter(|i| i.is_live()).map(|i| i.device.clone());
        if let Some(had) = had.as_ref().filter(|h| live.as_deref() == Some(&h.name)) {
            return Ok(had.clone());
        }
        let any_mic = role == Role::Mic && want.device.is_none();
        let (list, outputs) = (self.devices(), self.call_outputs());
        if let Some(had) = &had {
            match inputs::target(role, want, Some(had), &list, &outputs) {
                Ok(found) => return Ok(found),
                Err(why) if !any_mic => return Err(format!("the {} input stays as it was: {}: {why}", role.name(), had.name)),
                Err(_) => {}
            }
        }
        if role == Role::Synth
            && want.device.is_none()
            && let Some(name) = live.filter(|n| hub::is_synth_interface(n))
        {
            // Any microAUDIO is meant, and one is open.
            return Ok(inputs::Had::unlisted(name));
        }
        match inputs::target(role, want, None, &list, &outputs) {
            Err(_) if !any_mic => Ok(inputs::Had::unlisted(want.device.clone().unwrap_or_else(|| PREFERRED_INPUT.to_string()))),
            found => found,
        }
    }
}

/// The file at `path`, leniently, and whether there was one: each key dropped logged by name, and
/// a file that cannot be read logged and read as the defaults (it counts as found, so the window
/// does not greet it as a first launch).
fn read_logged(path: &Path) -> (Settings, bool) {
    match settings::load(path) {
        Ok(loaded) => {
            for d in &loaded.dropped {
                tracing::warn!("settings: {} in {} ignored: {}", d.key, path.display(), d.why);
            }
            (loaded.settings, loaded.found)
        }
        Err(e) => {
            tracing::error!("settings not read, the defaults run: {e}");
            (Settings::default(), true)
        }
    }
}

/// The keys whose values differ between `a` and `b`, in the file's order.
fn changed_keys(a: &Settings, b: &Settings) -> Vec<&'static str> {
    let (a, b) = (json!(a), json!(b));
    settings::FIELDS.iter().map(|f| f.key).filter(|k| a.get(k) != b.get(k)).collect()
}

/// The home of this process, once the program has installed it.
static PROCESS_HOME: OnceLock<Arc<SettingsHome>> = OnceLock::new();

/// Make `home` the one settings home of this process, and its settings at this moment the ones
/// the process launched with (`settings::set_launch`), which the save folders and the disk budget
/// are read from. The program calls this once, after it reads the file and before it starts any
/// mode, so every server it starts finds the home however it was started. A second call is
/// refused (false) and changes nothing.
pub fn install(home: Arc<SettingsHome>) -> bool {
    let launched = home.running();
    if PROCESS_HOME.set(home).is_err() {
        tracing::warn!("settings: a second home for this process was refused");
        return false;
    }
    settings::set_launch(launched)
}

/// The homes attached to single engines, for a test that runs several engines in one process.
static HOMES: Mutex<Vec<(Weak<Engine>, Arc<SettingsHome>)>> = Mutex::new(Vec::new());

/// Make `home` the settings home of `engine` alone, in place of the process's home and of any
/// attached before it.
pub fn attach(engine: &Arc<Engine>, home: Arc<SettingsHome>) {
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    homes.retain(|(e, _)| e.strong_count() > 0 && !std::ptr::eq(e.as_ptr(), Arc::as_ptr(engine)));
    homes.push((Arc::downgrade(engine), home));
}

/// The settings home of `engine`: the one attached to it, else the process's.
pub fn home_of(engine: &Arc<Engine>) -> Option<Arc<SettingsHome>> {
    let homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    let attached = homes.iter().find(|(e, _)| std::ptr::eq(e.as_ptr(), Arc::as_ptr(engine))).map(|(_, h)| h.clone());
    attached.or_else(|| PROCESS_HOME.get().cloned())
}

/// Echo cancelling as set_settings takes it: what is left out stays as it is.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EchoParams {
    /// "auto" (take the synth out only while the mic hears it), "headphones" (off), "desk_speakers", "big_room" (a
    /// longer echo) or "custom" (the three values below). Left out with one of them given, it becomes custom.
    #[serde(default)]
    pub preset: Option<EchoPreset>,
    /// How much of the synth to take out, 0-100 percent.
    #[serde(default)]
    pub amount_pct: Option<u8>,
    /// Longest echo followed, 50-400 ms.
    #[serde(default)]
    pub longest_ms: Option<u16>,
    /// "slow", "normal" or "fast": how soon it follows a change in the room.
    #[serde(default)]
    pub learning: Option<EchoLearning>,
}

impl EchoParams {
    fn over(&self, was: EchoCancel) -> EchoCancel {
        let by_hand = self.amount_pct.is_some() || self.longest_ms.is_some() || self.learning.is_some();
        EchoCancel {
            preset: self.preset.unwrap_or(if by_hand { EchoPreset::Custom } else { was.preset }),
            amount_pct: self.amount_pct.unwrap_or(was.amount_pct),
            longest_ms: self.longest_ms.unwrap_or(was.longest_ms),
            learning: self.learning.unwrap_or(was.learning),
        }
    }
}

/// The seconds of a recording [`read_tone`] reads: an average over more moves little.
const TONE_READ_S: f64 = 300.0;

const _: () = assert!(voice_mix::TONE_BANDS == ps3300_audio::vocoder::BANDS);

/// The average tone of the voice in a WAV, for [`Like`]. A refusal is logged.
pub fn read_tone(path: &Path) -> Result<Tone, String> {
    let read = || {
        let (x, _, sr) = ps3300_audio::wav::read_mono_head_and_peak(&crate::server::reference_wav(path)?, None, TONE_READ_S)?;
        ps3300_audio::vocoder::tone_of(&x, sr).map(Tone).map_err(|e| format!("{}: {e}", path.file_name().unwrap_or_default().to_string_lossy()))
    };
    read().inspect_err(|e| tracing::warn!("a recording's tone not taken: {e}"))
}

/// Vocoder's voice as set_settings takes it, done in this order: start_from, the blend, the dials
/// and the recording given, save_as, forget.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VoiceParams {
    /// A built-in character or a voice kept by name to begin with. Left out, the voice as it is now.
    #[serde(default)]
    pub start_from: Option<String>,
    /// Another voice to move toward, by name; blend_pct says how far.
    #[serde(default)]
    pub blend_with: Option<String>,
    /// How far toward blend_with, 0 to 100. Default 50.
    #[serde(default)]
    pub blend_pct: Option<u8>,
    /// How clearly the words come, 0 to 100.
    #[serde(default)]
    pub words: Option<i8>,
    /// The throat, -100 (a giant's) to 100 (a child's), 0 the speaker's own. Past 50 either way the synth also goes an
    /// octave under or over.
    #[serde(default)]
    pub size: Option<i8>,
    /// How much of a machine, 0 to 100: less bend, stepping notes, a metallic edge, and from 50 an octave under.
    #[serde(default)]
    pub machine: Option<i8>,
    /// How many voices, 0 to 100: a wider unison, then from 50 the fifth and the octave.
    #[serde(default)]
    pub choir: Option<i8>,
    /// How much breath, 0 to 100: hoarse, then a whisper with no pitch.
    #[serde(default)]
    pub breath: Option<i8>,
    /// How far the synth's own knobs move under the words, 0 to 100.
    #[serde(default)]
    pub strange: Option<i8>,
    /// Let a sustained pitch widen CENTER and RIGHT by up to seven cents each after 180 ms.
    /// False restores the usual fixed spread. Saved and recalled with the six Vocoder dials.
    #[serde(default)]
    pub voice_spread: Option<bool>,
    /// A recording of someone speaking or singing, at least 5 s of voice and better 15: the words take on its average
    /// tone, dark or bright, boxy or thin. Give a .wav path under recordings/ or the approved input folder.
    /// Saved microphone takes need read permission. Only the tone is kept. An empty string goes back to your own.
    #[serde(default)]
    pub sounds_like: Option<String>,
    /// How much of that tone to take on, 0 to 100. Default 100.
    #[serde(default)]
    pub sounds_like_pct: Option<u8>,
    /// What `sounds_like` holds, read before the settings are locked (`read_tone`).
    #[serde(skip)]
    tone: Option<Tone>,
    /// Keep the voice this call makes under this name, up to 24 characters; a kept voice of the same name is replaced.
    #[serde(default)]
    pub save_as: Option<String>,
    /// Drop the kept voice of this name.
    #[serde(default)]
    pub forget: Option<String>,
}

impl VoiceParams {
    fn over(&self, s: &mut Settings) -> Result<(), String> {
        let mut mix = s.voice();
        if let Some(name) = &self.start_from {
            mix = voice_mix::find(&s.vocoder_voices, name)?;
        }
        match (&self.blend_with, self.blend_pct) {
            (None, Some(_)) => return Err("blend_pct needs blend_with, the voice to move toward".into()),
            (_, Some(p)) if p > 100 => return Err(format!("blend_pct {p} is not 0 to 100")),
            (Some(name), pct) => mix = mix.blend(voice_mix::find(&s.vocoder_voices, name)?, pct.unwrap_or(50)),
            (None, None) => {}
        }
        let mix = VoiceMix {
            words: self.words.unwrap_or(mix.words),
            size: self.size.unwrap_or(mix.size),
            machine: self.machine.unwrap_or(mix.machine),
            choir: self.choir.unwrap_or(mix.choir),
            breath: self.breath.unwrap_or(mix.breath),
            strange: self.strange.unwrap_or(mix.strange),
            voice_spread: self.voice_spread.unwrap_or(mix.voice_spread),
            like: match (self.sounds_like.as_deref().map(str::trim), self.tone, self.sounds_like_pct) {
                (Some(""), _, None) => None,
                (Some(""), _, Some(_)) => return Err("sounds_like_pct needs a recording, and sounds_like is empty".into()),
                (Some(_), Some(tone), pct) => Some(Like { tone, pct: pct.unwrap_or(100) }),
                (Some(file), None, _) => return Err(format!("{file} was not read")),
                (None, _, None) => mix.like,
                (None, _, Some(pct)) => Some(Like { pct, ..mix.like.ok_or("sounds_like_pct needs sounds_like, the recording")? }),
            },
        };
        mix.check()?;
        s.set_voice(mix);
        if let Some(name) = &self.save_as {
            voice_mix::save(&mut s.vocoder_voices, name, mix)?;
        }
        if let Some(name) = &self.forget {
            voice_mix::forget(&mut s.vocoder_voices, name)?;
        }
        Ok(())
    }
}

/// The call output as set_settings takes it: what is left out stays as it is.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallParams {
    /// true plays, false stops.
    #[serde(default)]
    pub on: Option<bool>,
    /// Output device name or part of it, as list_audio_inputs gives it under outputs. An empty string goes back to the
    /// default, "PS-3300 Call". Never a device the hub reads as an input.
    #[serde(default)]
    pub device: Option<String>,
    /// How much of the microphone goes under the synth, 0 to 1. 0 plays the synth alone.
    #[serde(default)]
    pub voice_mix: Option<f32>,
    /// The gain on the whole output, 0 to 1.
    #[serde(default)]
    pub level: Option<f32>,
}

impl CallParams {
    fn over(&self, was: &CallOutput) -> CallOutput {
        CallOutput {
            on: self.on.unwrap_or(was.on),
            device: match self.device.as_deref().map(str::trim) {
                None => was.device.clone(),
                Some("") => None,
                Some(d) => Some(d.to_string()),
            },
            voice_mix: self.voice_mix.unwrap_or(was.voice_mix),
            level: self.level.unwrap_or(was.level),
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetSettingsParams {
    /// MIDI port name or part of it, e.g. "PS-3300". An empty string goes back to finding the synth by name. Applies
    /// now: the engine reconnects.
    #[serde(default)]
    pub midi_port: Option<String>,
    /// The synth's Global MIDI channel, 1-16, as set on the synth. Applies now: what holds notes is released on the
    /// old channel first.
    #[serde(default)]
    pub global_channel: Option<u8>,
    /// "detect" (read it from the synth at each connect), "multi" or "single": what to assume about the synth's
    /// Multi-channel MIDI until it is read. Applies at the next launch.
    #[serde(default)]
    pub midi_mode: Option<MidiMode>,
    /// Only the window can select an input, including the synth channel.
    #[serde(default)]
    #[schemars(skip)]
    pub synth_input: Option<Value>,
    #[serde(default)]
    #[schemars(skip)]
    pub mic_input: Option<Value>,
    /// Takes the synth, heard from speakers, out of the mic for the Stage modes that read a voice. Applies now, to a
    /// mode that runs too.
    #[serde(default)]
    pub echo_cancel: Option<EchoParams>,
    /// How Sing's chords follow the voice: "steady" (hold through slides and short gaps) or "quick" (move 40 ms
    /// sooner, stop as soon as the voice does). A Sing running from the window takes it now, any other when it next
    /// starts.
    #[serde(default)]
    pub sing_chords: Option<SingChords>,
    /// The pitch Sing's chords sound at: "sung" (the default: they bend with the voice, slides and off notes
    /// included) or "corrected" (each note in tune, of sing_key when one is set, with the voice's vibrato over it). A
    /// Sing running from the window takes it now, any other when it next starts.
    #[serde(default)]
    pub sing_pitch: Option<SingPitch>,
    /// The key Sing's chords are in, as {"tonic": "A", "scale": "minor"}. Each note sung then takes the major or minor
    /// chord that fits, and the notes between bend it. Scale "off" gives every note the same major chord. Scale "auto"
    /// ({"scale": "auto"}, no tonic) finds the key from the notes sung, playing as with no key until it has; get_settings
    /// gives the key found as sing_key_found_now. A Sing running from the window takes it now, any other when it next
    /// starts.
    #[serde(default)]
    pub sing_key: Option<SingKey>,
    /// The meter Sing accents, as {"beats": 3, "bpm": 120}: beats a bar 2, 3, 4 or 6 (0 is off, the default) and the
    /// beat's tempo, 40 to 300. The first note sung is beat 1; a note that starts within a tenth of a beat of one takes
    /// it, a downbeat 3 dB louder and the middle beat of 4 or 6 1.5 dB. A Sing running from the window takes it now,
    /// any other when it next starts.
    #[serde(default)]
    pub sing_meter: Option<SingMeter>,
    /// How many panels Talkbox plays the keys held on, 1 to 3: 1 LEFT alone, 2 LEFT and CENTER, 3 all three (the
    /// default). On a multi-channel synth the keyboard plays LEFT alone and Talkbox copies the keys to the others; in
    /// single-channel mode the keyboard plays every panel and this has no effect. A Talkbox running from the window
    /// takes it now, any other when it next starts.
    #[serde(default)]
    pub talkbox_panels: Option<u8>,
    /// How exact every Stage mode plays: on (true or false), amount_pct 0 to 100 and seed, all three given together.
    /// On, each key press's move comes out a little late, bigger, smaller, longer or shorter, and the knobs a mode
    /// moves wander slowly; the mixer's volumes stay exact, and one seed repeats. A mode running from the window
    /// takes it now, any other when it next starts.
    #[serde(default)]
    pub sloppy: Option<Sloppy>,
    /// Choose chirp (default), Bright, Low, Bramble or a learned character for Chirp's keys. Use learn_character
    /// with list true for available names. Built-ins also accept other capitalizations.
    /// An exact learned name takes precedence. Unknown names are refused with a list of choices. The window's
    /// Chirp starts a new phrase immediately. Other runs take the change at their next start. If the saved name
    /// cannot be resolved, Chirp plays chirp and get_settings explains why under stage_character_now.
    #[serde(default)]
    pub stage_character: Option<String>,
    /// Only the window can enable the microphone track.
    #[serde(default)]
    #[schemars(skip)]
    pub record_mic: Option<Value>,
    /// Request local Vocoder playback, true by default. Independent of Call and recording. Applies now.
    #[serde(default)]
    pub hear_vocoder: Option<bool>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub vocoder_output: Option<Value>,
    /// How loud the loop plays, dB over how it was played: -40 (silence) to 12. Applies now.
    #[serde(default)]
    pub loop_level_db: Option<f32>,
    /// How late outputs are heard past what they report, as {"MacBook Pro Speakers": 45.5}, 0 to 250 ms each: the loop
    /// plays that much ahead. looper's time_output measures it. An output left out keeps its own, and 0 drops it. Applies
    /// now.
    #[serde(default)]
    pub output_delays_ms: Option<BTreeMap<String, f32>>,
    /// Who Vocoder speaks as: "clear" (your own mouth, the default), "giant", "small", "whisper", "machine", "choir" or
    /// "storm" (the synth's knobs all moving under the words). A Vocoder running from the window takes it now, any other
    /// when it next starts.
    #[serde(default)]
    pub vocoder_character: Option<VocoderCharacter>,
    /// The voice Vocoder speaks with, by its dials: move, blend, keep or forget one. Applies as vocoder_character does.
    #[serde(default)]
    pub voice: Option<VoiceParams>,
    /// The call output: the synth input, and the microphone under it, played to an output device that Zoom or Google
    /// Meet picks as its microphone: PS-3300 Call, this program's own loopback driver. Applies now.
    #[serde(default)]
    pub call_output: Option<CallParams>,
    /// Only the window can move or reset the shared preset library.
    #[serde(default, deserialize_with = "supplied_preset_folder")]
    #[schemars(skip)]
    pub presets_dir: Option<Value>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub mcp_port: Option<Value>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub tool_profile: Option<Value>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub disk_budget_mb: Option<Value>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub save_dirs: Option<Value>,
    /// Refused: the window sets it.
    #[serde(default)]
    #[schemars(skip)]
    pub speaker_saver: Option<Value>,
}

/// Keep an explicit null distinct from an omitted key so a reset is refused too.
fn supplied_preset_folder<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

impl SetSettingsParams {
    /// The window-only keys this call carries, each with what it is.
    fn window_only(&self) -> Vec<(&'static str, &'static str)> {
        let given = [
            self.synth_input.is_some(),
            self.mic_input.is_some(),
            self.record_mic.is_some(),
            self.vocoder_output.is_some(),
            self.mcp_port.is_some(),
            self.tool_profile.is_some(),
            self.disk_budget_mb.is_some(),
            self.presets_dir.is_some(),
            self.save_dirs.is_some(),
            self.speaker_saver.is_some(),
        ];
        WINDOW_ONLY.iter().zip(given).filter(|(_, g)| *g).map(|(k, _)| *k).collect()
    }

    /// Check the requested edit and name any key whose value is out of range.
    fn edit(&self) -> Result<impl FnOnce(&mut Settings) -> Result<(), String> + use<>, String> {
        if let Some(ch) = self.global_channel
            && !(1..=16).contains(&ch)
        {
            return Err(format!("global_channel {ch} is not a MIDI channel: give 1-16, as set on the synth"));
        }
        let midi_port = self.midi_port.as_deref().map(|p| Some(p.trim().to_string()).filter(|p| !p.is_empty()));
        let global_channel = self.global_channel;
        let midi_mode = self.midi_mode;
        let echo_cancel = self.echo_cancel;
        let (sing_chords, sing_pitch, sing_key) = (self.sing_chords, self.sing_pitch, self.sing_key);
        let (sing_meter, talkbox_panels, hear_vocoder) = (self.sing_meter, self.talkbox_panels, self.hear_vocoder);
        let (vocoder_character, voice) = (self.vocoder_character, self.voice.clone());
        let sloppy = self.sloppy;
        // Whether one of that name is kept is asked by the tool, which has the folder.
        let stage_character = self.stage_character.as_deref().map(|n| n.trim().to_string());
        if let Some(name) = &stage_character {
            settings::check_stage_character(name)?;
        }
        let (loop_level_db, delays) = (self.loop_level_db, self.output_delays_ms.clone());
        if let Some(m) = sing_meter {
            m.check()?;
        }
        if let Some(c) = &self.call_output {
            for (name, x) in [("voice_mix", c.voice_mix), ("level", c.level)] {
                if let Some(x) = x
                    && !(0.0..=1.0).contains(&x)
                {
                    return Err(format!("call_output {name} {x} is out of range: give 0 to 1"));
                }
            }
        }
        let call_output = self.call_output.clone();
        Ok(move |s: &mut Settings| {
            if let Some(p) = midi_port {
                s.midi_port = p;
            }
            if let Some(ch) = global_channel {
                s.global_channel = ch;
            }
            if let Some(m) = midi_mode {
                s.midi_mode = m;
            }
            if let Some(e) = echo_cancel {
                s.echo_cancel = e.over(s.echo_cancel);
            }
            if let Some(c) = sing_chords {
                s.sing_chords = c;
            }
            if let Some(p) = sing_pitch {
                s.sing_pitch = p;
            }
            if let Some(k) = sing_key {
                s.sing_key = k;
            }
            if let Some(m) = sing_meter {
                s.sing_meter = m;
            }
            if let Some(n) = talkbox_panels {
                s.talkbox_panels = n;
            }
            if let Some(l) = sloppy {
                s.sloppy = l;
            }
            if let Some(name) = stage_character {
                s.stage_character = name;
            }
            if let Some(on) = hear_vocoder {
                s.hear_vocoder = on;
            }
            if let Some(db) = loop_level_db {
                s.loop_level_db = db;
            }
            if let Some(d) = delays {
                s.output_delays_ms = crate::loop_tools::delays_over(&s.output_delays_ms, &d)?;
            }
            if let Some(who) = vocoder_character {
                s.set_voice(who.mix());
            }
            if let Some(v) = voice {
                v.over(s)?;
            }
            if let Some(c) = call_output {
                s.call_output = c.over(&s.call_output);
            }
            Ok(())
        })
    }
}

/// An open input as list_audio_inputs gives it.
fn open_input(hub: &AudioHub, role: Role) -> Value {
    hub.input(role).map_or(Value::Null, |i| {
        let level = i.level_dbfs(LEVEL_WINDOW_S);
        json!({
            "device": i.device,
            "channel": i.channel + 1,
            "sample_rate": i.sample_rate,
            "audio_arriving": i.is_live(),
            "level_dbfs": level.is_finite().then_some((level * 10.0).round() / 10.0),
        })
    })
}

/// What get_settings gives for `home`: the file, what runs (the save folders and the disk budget
/// as the parts that use them read them, a variable that wins over the file included), the
/// folder the preset library reads now, each setting's terms, and the key a Sing running on an
/// auto key has found (`sing_key_found`).
fn settings_answer(home: &SettingsHome, settings: &Settings, speaker_saver_on: bool, sing_key_found: Option<String>) -> Value {
    let flagged = home.flagged();
    let mut flagged_now = flagged.clone();
    let budget_mb = crate::retention::Policy::from_env().budget_bytes / (1024 * 1024);
    let save_dirs = ps3300_core::save_jail::extra_dirs();
    if std::env::var_os(crate::retention::BUDGET_ENV).is_some_and(|v| !v.is_empty()) {
        flagged_now.push("disk_budget_mb");
    }
    if std::env::var_os(ps3300_core::save_jail::SAVE_DIRS_ENV).is_some() {
        flagged_now.push("save_dirs");
    }
    let mut running = json!(settings);
    running["disk_budget_mb"] = json!(budget_mb);
    running["save_dirs"] = json!(save_dirs);
    let fields: Vec<Value> = settings::FIELDS
        .iter()
        .map(|f| {
            json!({
                "key": f.key,
                "label": f.label,
                "applies": f.applies,
                "changed_by": if window_only(f.key) { ChangedBy::WindowOnly } else { f.changed_by },
                "set_by_launch_flag": flagged_now.contains(&f.key),
            })
        })
        .collect();
    json!({
        "file": home.path().display().to_string(),
        "saved": home.saved(),
        "running": running,
        "presets_folder": home.library().dir.display().to_string(),
        "fields": fields,
        "speaker_saver": {
            "on": speaker_saver_on,
            "note": "Never saved: it is on at every launch, and only the window turns it off.",
        },
        "call_output_now": home.hub().call_status(),
        "synth_input_warning_now": home.hub().synth_input_note(),
        "sing_key_found_now": sing_key_found,
    })
}

impl Ps3300McpServer {
    /// The settings home this server's engine has, or the refusal that says there is none.
    fn settings_home(&self) -> Result<Arc<SettingsHome>, String> {
        home_of(self.engine()).ok_or_else(|| "this process keeps no settings file (it was started without one)".to_string())
    }
}

#[tool_router(router = settings_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(description = GET_SETTINGS, annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn get_settings(&self, params: Parameters<GetSettingsParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("get_settings");
        match self.settings_home() {
            Ok(home) => {
                // The key a Sing found is what it heard of the person's voice: a program gets it only
                // while the person lets programs record the microphone, as get_job does
                // (policy_tools::mic_rule).
                let found = self.engine().policy_status().and_then(|p| p.sing_key_found).filter(|_| home.hub().agent_record_mic.allowed());
                let running = home.running();
                let voice = match stage_voice::describe_controls(&running, home.hub().vocoder_mix(), params.0.preview_voice.as_deref()) {
                    Ok(report) => report,
                    Err(why) => {
                        tracing::warn!("get_settings refused: {why}");
                        return fail(why);
                    }
                };
                let mut answer = settings_answer(&home, &running, self.engine().read(|s| s.limiter.speaker_saver), found);
                answer["stage_vocoder"] = voice;
                answer["stage_vocoder"]["monitor"] = json!(home.hub().vocoder_monitor());
                // What Chirp's keys perform now: the saved character, or chirp and why when that
                // one's file is gone or does not load.
                let (saved, store) = (running.stage_character, self.characters.clone());
                let cast = tokio::task::spawn_blocking(move || ps3300_core::learned::or_chirp(&saved, store.as_ref())).await;
                if let Ok((plays, why)) = cast {
                    answer["stage_character_now"] = json!({ "plays": plays, "fell_back_because": why });
                }
                ok(answer)
            }
            Err(e) => fail(e),
        }
    }

    #[tool(description = LIST_AUDIO_INPUTS, annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn list_audio_inputs(&self) -> Result<CallToolResult, ErrorData> {
        self.mark("list_audio_inputs");
        let home = self.settings_home().ok();
        let found = home.as_ref().map(|h| (h.reach.list.clone(), h.hub().clone()));
        let (list, hub) = found.unwrap_or_else(|| (Arc::new(hub::input_device_list) as Arc<DeviceList>, self.hub().clone()));
        // The system can take a moment to list its devices.
        let listed = tokio::task::spawn_blocking(move || {
            let (outputs, installed) = home.map_or_else(|| (call::output_device_list(), call::driver_installed()), |h| (h.output_devices(), h.driver_installed()));
            (list(), outputs, installed)
        })
        .await;
        let (devices, outputs, installed) = match listed {
            Ok(d) => d,
            Err(e) => return fail(format!("the device list stopped before it finished: {e}")),
        };
        let driver = call::driver_state(installed, &outputs);
        ok(json!({
            "devices": devices,
            "outputs": outputs,
            "call_driver": driver,
            "synth_input": open_input(&hub, Role::Synth),
            "mic_input": open_input(&hub, Role::Mic),
            "call_output": hub.call_status(),
        }))
    }

    #[tool(description = SET_SETTINGS, annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false))]
    async fn set_settings(&self, params: Parameters<SetSettingsParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("set_settings");
        let mut p = params.0;
        let refused = p.window_only();
        if !refused.is_empty() {
            let named: Vec<String> = refused.iter().map(|(k, what)| format!("{k} ({what})")).collect();
            let why = format!("{} not changed: the window sets {}. Nothing was changed", named.join(", "), if refused.len() == 1 { "it" } else { "them" });
            tracing::warn!("set_settings refused: {why}");
            return fail(why);
        }
        if let Some(v) = &mut p.voice
            && let Some(file) = v.sounds_like.as_deref().map(str::trim).filter(|f| !f.is_empty())
        {
            let found = self.recording_input_jail("sounds_like").resolve_existing(file).map_err(|e| e.0);
            let read = match found {
                // Five minutes of WAV take a moment to read, so not on the thread that answers.
                Ok(path) => tokio::task::spawn_blocking(move || read_tone(&path)).await.unwrap_or_else(|e| Err(format!("the read stopped: {e}"))),
                Err(e) => Err(e),
            };
            match read {
                Ok(tone) => v.tone = Some(tone),
                Err(why) => {
                    tracing::warn!("set_settings refused: {why}");
                    return fail(format!("{why}. Nothing was changed"));
                }
            }
        }
        // A character is set only while there is one of that name: a built-in one, or a file in
        // the characters folder that loads. One removed later is not refused anywhere: Chirp then
        // plays chirp (`learned::or_chirp`).
        if let Some(name) = p.stage_character.as_deref().map(str::trim).map(str::to_string) {
            let store = self.characters.clone();
            let found = tokio::task::spawn_blocking(move || ps3300_core::learned::find(&name, store.as_ref()).map(|_| ())).await;
            if let Err(e) = found.unwrap_or_else(|e| Err(format!("the read stopped: {e}"))) {
                let why = format!("stage_character: {e}");
                tracing::warn!("set_settings refused: {why}");
                return fail(format!("{why}. Nothing was changed"));
            }
        }
        let edit = match p.edit() {
            Ok(e) => e,
            Err(why) => {
                tracing::warn!("set_settings refused: {why}");
                return fail(format!("{why}. Nothing was changed"));
            }
        };
        let home = match self.settings_home() {
            Ok(h) => h,
            Err(e) => return fail(e),
        };
        let _admitted = match self.admit(Use::Edit) {
            Ok(a) => a,
            Err(why) => {
                tracing::warn!("set_settings refused: {why}");
                return fail(format!("{why}. Nothing was changed"));
            }
        };
        // Opening an audio input can take seconds, so the change runs where waiting is allowed.
        let (engine, at) = (self.engine().clone(), home.clone());
        let changed = match tokio::task::spawn_blocking(move || at.change_if(&engine, "an agent", edit)).await {
            Ok(c) => c,
            Err(e) => Err(format!("the change stopped before it finished: {e}")),
        };
        match changed {
            Ok(c) => {
                let applied: serde_json::Map<String, Value> = c
                    .applied
                    .iter()
                    .map(|(k, r)| (k.to_string(), r.as_ref().map_or_else(|e| json!({ "not_in_effect": e }), |d| json!(d))))
                    .collect();
                ok(json!({
                    "saved": c.saved,
                    "in_effect_now": applied,
                    "at_next_launch": c.next_launch,
                    "settings": home.saved(),
                }))
            }
            Err(e) => fail(format!("{e}. Nothing was changed")),
        }
    }
}

/// Whether `key` is one only the window changes, as set_settings refuses it.
pub fn window_only(key: &str) -> bool {
    WINDOW_ONLY.iter().any(|(k, _)| *k == key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_audio::hub::{HubInput, Writer};
    use ps3300_core::policy::{self, Policy};
    use ps3300_midi::{EngineConfig, FakeSynth};
    use std::time::{Duration, Instant};

    const SR: u32 = 48_000;

    /// A folder of the test's own, under `tag`, removed when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let d = ps3300_core::test_dir::fresh(&format!("settings-{tag}"));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An opener that makes a synthetic input for any name but "Missing", keeping its writer fed.
    fn opener() -> (Arc<Opener>, Arc<Mutex<Vec<Writer>>>) {
        let writers = Arc::new(Mutex::new(Vec::new()));
        let kept = writers.clone();
        let open = move |hint: Option<&str>, channel: u16| -> Result<Arc<HubInput>, String> {
            if hint == Some("Missing") {
                return Err("no audio input matching \"Missing\"".into());
            }
            let (input, mut w) = HubInput::synthetic(hint.unwrap_or("Default Input"), channel, SR);
            w.push(&[0.0; 480]);
            kept.lock().unwrap().push(w);
            Ok(input)
        };
        (Arc::new(open), writers)
    }

    fn devices() -> Arc<DeviceList> {
        Arc::new(|| vec![InputDevice { name: "microAUDIO 22".into(), channels: 2 }, InputDevice { name: "USB Mic".into(), channels: 1 }])
    }

    /// One output that opens nothing, so no test waits on the machine's audio.
    fn outputs() -> Arc<CallDevices> {
        Arc::new(CallDevices {
            list: Box::new(|| vec![call::OutputDevice { name: "Test Speakers".into(), channels: 2 }]),
            open: Box::new(|_, _, _, _| Err("no output opens in this test".into())),
            watch: false,
            installed: || false,
            default: || Some("Test Speakers".into()),
        })
    }

    struct Rig {
        server: Ps3300McpServer,
        home: Arc<SettingsHome>,
        hub: Arc<AudioHub>,
        _writers: Arc<Mutex<Vec<Writer>>>,
        dir: Dir,
    }

    /// A server on an engine with a settings home of its own, in a folder of the test's own: the
    /// library is `presets/` there unless the Presets folder names another, as beside the program.
    fn rig(tag: &str, file: Option<&str>) -> Rig {
        let dir = Dir::new(tag);
        let path = dir.0.join(settings::FILE_NAME);
        if let Some(text) = file {
            std::fs::write(&path, text).unwrap();
        }
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let (open, writers) = opener();
        let found = dir.0.join("presets");
        let presets: Arc<PresetsFolder> = Arc::new(move |p: Option<&Path>| p.map_or_else(|| found.clone(), Path::to_path_buf));
        let home = SettingsHome::load(path, &Flags::default(), Reach { hub: hub.clone(), open, list: devices(), presets });
        home.set_call_devices(outputs());
        attach(&engine, home.clone());
        let server = Ps3300McpServer::with_hub(home.data_dir(), engine, home.library(), hub.clone());
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        Rig { server, home, hub, _writers: writers, dir }
    }

    /// `name` called with `args` by an MCP client over an in-process pipe, as an agent calls it.
    pub(super) async fn call(s: &Ps3300McpServer, name: &str, args: Value) -> CallToolResult {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        let served = s.clone();
        tokio::spawn(async move {
            if let Ok(r) = served.serve(server_end).await {
                let _ = r.waiting().await;
            }
        });
        let client = ().serve(client_end).await.unwrap();
        let r = client.call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(args.as_object().cloned().unwrap_or_default())).await;
        let _ = client.cancel().await;
        r.unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    pub(super) fn text(r: &CallToolResult) -> String {
        serde_json::to_value(r).unwrap()["content"][0]["text"].as_str().unwrap_or_default().to_string()
    }

    #[tokio::test]
    async fn input_folder_approval_is_shared_revocable_and_cannot_escape_through_a_link() {
        let r = rig("input-boundary", None);
        let hub = r.server.hub();
        let root = r.dir.0.join("shared");
        std::fs::create_dir_all(&root).unwrap();
        let granted = root.canonicalize().unwrap();
        let private = r.dir.0.join("private.wav");
        std::fs::write(&private, b"private").unwrap();
        std::fs::write(granted.join("external.wav"), b"external").unwrap();
        std::fs::write(granted.join("keys.mid"), b"midi").unwrap();
        let client = r.server.clone();
        let check = |server: &Ps3300McpServer, tool: &str, mut args: Value| {
            server.approve_input_paths(tool, args.as_object_mut().unwrap()).map(|()| args)
        };
        let job = json!({"tool":"measure","arguments":{"reference_wav":"external.wav"}});
        assert!(check(&client, "start_job", job.clone()).is_err());
        assert!(hub.set_agent_input_from_window(Some(std::path::Path::new("."))).is_err());
        hub.set_agent_input_from_window(Some(&root)).unwrap();
        let ok = check(&client, "start_job", job.clone()).unwrap();
        assert_eq!(ok["arguments"]["reference_wav"], json!(granted.join("external.wav")));
        assert!(check(&client, "play_midi_file", json!({"path":"keys.mid"})).is_ok());
        assert!(check(&client, "voice_to_patch", json!({"wav":private})).is_err());
        assert!(check(&client, "voice_to_patch", json!({"wav":"../private.wav"})).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&private, granted.join("escape.wav")).unwrap();
            assert!(check(&client, "voice_to_patch", json!({"wav":"escape.wav"})).is_err());
        }
        assert!(check(&r.server.window_session(), "voice_to_patch", json!({"wav":private})).is_ok());
        hub.set_agent_input_from_window(None).unwrap();
        assert!(check(&client, "start_job", job).is_err());
        assert!(check(&client, "play_midi_file", json!({"path":granted.join("keys.mid")})).is_err());
        r.server.engine().shutdown();
    }

    #[tokio::test]
    async fn voice_input_approval_checks_save_only_paths_and_each_recording_before_work() {
        use ps3300_audio::consent::{Recording, Source};
        use ps3300_core::save_jail::SaveJail;
        let r = rig("voice-approval", None);
        let own = r.dir.0.join("recordings");
        let save = r.dir.0.join("save");
        let shared = r.dir.0.join("shared");
        for dir in [&own, &save, &shared] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let client = r.server.clone().with_capture_jail(SaveJail::new("take", Some(own.clone()), vec![save.clone()]).require_extension("wav"));
        let write = |path: &Path, source| ps3300_audio::wav::write_recording(path, &[0.1; 480], 48_000, &Recording::local(source)).unwrap();
        write(&save.join("output.wav"), Source::Synth);
        write(&shared.join("mic.wav"), Source::Microphone);
        write(&own.join("older.wav"), Source::Unclassified);
        write(&own.join("clean.wav"), Source::Synth);
        r.hub.set_agent_input_from_window(Some(&shared)).unwrap();
        let cases = |path: &Path| [
            ("replay_voice", json!({"file":path,"factory":"talkbox","note_trace_ms":u32::MAX})),
            ("learn_character", json!({"name":"bird","files":["clean",path]})),
            ("learn_character", json!({"name":"chirp","fit":["clean",path]})),
            ("set_settings", json!({"voice":{"sounds_like":path}})),
        ];
        for (path, reason) in [
            (save.join("output.wav"), "approved input folder"),
            (own.join("older.wav"), "microphone permission"),
            (shared.join("mic.wav"), "microphone permission"),
        ] {
            let path = path.canonicalize().unwrap();
            for (tool, args) in cases(&path) {
                let reply = call(&client, tool, args).await;
                assert!(reply.is_error == Some(true) && text(&reply).contains(reason), "{tool}: {}", text(&reply));
                assert!(!text(&reply).contains(path.to_str().unwrap()), "{tool}: {}", text(&reply));
            }
        }
        assert!(!r.dir.0.join("characters/bird.json").exists());
        assert!(r.home.running().voice().like.is_none());
        assert!(client.jobs().list().is_empty());
        for granted in [true, false] {
            r.hub.agent_read_mic.set_from_window(granted);
            for (tool, mut args) in cases(&shared.join("mic.wav").canonicalize().unwrap()) {
                assert_eq!(client.approve_input_paths(tool, args.as_object_mut().unwrap()).is_ok(), granted, "{tool}");
            }
        }
        r.server.engine().shutdown();
    }

    #[tokio::test]
    async fn voice_input_approval_uses_the_granted_folder_and_keeps_corpus_names() {
        let r = rig("voice-folder", None);
        let shared = r.dir.0.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        crate::character_tools::tests::chirps(&shared.join("bird.wav"), 36);
        r.hub.set_agent_input_from_window(Some(&shared)).unwrap();
        let client = &r.server;
        for (tool, args) in [
            ("learn_character", json!({"name":"bird","files":["bird"]})),
            ("learn_character", json!({"name":"chirp","fit":["bird.wav"]})),
            ("set_settings", json!({"voice":{"sounds_like":"bird.wav"}})),
        ] {
            let reply = call(client, tool, args.clone()).await;
            assert_ne!(reply.is_error, Some(true), "{tool}: {}", text(&reply));
            r.hub.set_agent_input_from_window(None).unwrap();
            let after = call(client, tool, args).await;
            assert!(text(&after).contains("approved input folder"), "{tool}: {}", text(&after));
            r.hub.set_agent_input_from_window(Some(&shared)).unwrap();
        }
        for file in ["bird", "sing1"] {
            let reply = call(client, "replay_voice", json!({"file":file,"factory":"talkbox","note_trace_ms":u32::MAX})).await;
            assert!(text(&reply).contains("must start inside the replay file"), "{}", text(&reply));
        }
        assert!(client.jobs().list().is_empty());
        r.server.engine().shutdown();
    }

    #[tokio::test]
    async fn input_folder_refusal_precedes_tool_validation_jobs_and_search_legs() {
        let r = rig("input-grant", None);
        let wav = r.dir.0.join("personal.wav");
        std::fs::write(&wav, b"private").unwrap();
        for (tool, args) in [
            ("voice_to_patch", json!({"wav":wav})),
            ("voice_to_trajectory", json!({"wav":wav})),
            ("voice_to_gesture", json!({"wav":wav})),
            ("measure", json!({"reference_wav":wav})),
            ("compare_gesture", json!({"reference_wav":wav})),
            ("start_job", json!({"tool":"measure", "arguments":{"reference_wav":wav}})),
            ("search_patch", json!({"compare_to_reference":{"reference_wav":wav}})),
            ("search_chain", json!({"legs":[{}, {"compare_gesture":{"reference_wav":wav}}]})),
            ("play_midi_file", json!({"path":r.dir.0.join("private.mid"), "dry_run":true})),
        ] {
            let answer = call(&r.server, tool, args).await;
            assert_eq!(answer.is_error, Some(true), "{tool}");
            let reason = text(&answer);
            assert!(reason.contains("approved input folder"), "{tool}: {reason}");
            assert!(!reason.contains("personal.wav") && !reason.contains("private.mid"));
        }
        r.server.engine().shutdown();
    }

    #[test]
    fn monitor_cannot_publish_after_a_saved_change_and_undo() {
        use ps3300_audio::vocoder::Hear;
        use std::sync::mpsc;
        let limit = Duration::from_secs(5);
        for route in [true, false] {
            let r = rig("pending-monitor", Some(r#"{"hear_vocoder":true}"#));
            for role in [Role::Mic, Role::Synth] {
                let (input, mut writer) = HubInput::synthetic(role.name(), 0, SR);
                writer.push(&[0.; 480]);
                r.hub.insert(role, input);
                r._writers.lock().unwrap().push(writer);
            }
            r.hub.set_call_private(true);
            let (tx, pending) = mpsc::channel();
            let mut devices = outputs();
            let d = Arc::get_mut(&mut devices).unwrap();
            d.watch = true;
            d.open = Box::new(move |name, synth, voice, levels| {
                let out = call::CallOutput::synthetic(name, synth, voice, levels);
                let (allow, go) = mpsc::channel();
                tx.send((out.clone(), allow)).map_err(|_| "test ended")?;
                go.recv_timeout(limit).map_err(|_| "test timed out")?;
                out.mark_callback();
                Ok(out)
            });
            let (a, b) = (r.home.clone(), r.home.clone());
            let on = r.hub.start_vocoder(Hear {
                devices,
                on: Box::new(move || a.running().hear_vocoder),
                output: Box::new(move || b.running().vocoder_output),
            }).unwrap();
            let (old, release) = pending.recv_timeout(limit).unwrap();
            let change = |away: bool| {
                r.home.change(r.server.engine(), "monitor test", |s| {
                    if route {
                        s.vocoder_output = away.then(|| "Other".to_owned());
                    } else {
                        s.hear_vocoder = !away;
                    }
                }).unwrap();
            };
            change(true);
            change(false);
            release.send(()).unwrap();
            let until = Instant::now() + limit;
            let (fresh, approve) = loop {
                assert!(on.local_monitor().unwrap().0.is_empty(), "stale monitor published, route={route}");
                if let Ok(open) = pending.try_recv() { break open; }
                assert!(Instant::now() < until, "monitor never retried");
                std::thread::sleep(Duration::from_millis(5));
            };
            assert!(r.hub.vocoder_heard_on().is_none());
            assert_eq!((old.levels().get().1, fresh.levels().get().1), (0., 0.));
            approve.send(()).unwrap();
            while r.hub.vocoder_heard_on().is_none() {
                assert!(Instant::now() < until, "fresh monitor did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(fresh.levels().get().1, 1.);
            change(true);
            assert!(r.hub.vocoder_heard_on().is_none());
            if !route {
                assert_eq!(r.hub.vocoder_monitor().state, ps3300_audio::vocoder::MonitorState::Off);
            }
            assert_eq!(fresh.levels().get().1, 0.);
            assert!(r.hub.call_private());
            drop(on);
        }
    }

    /// The three tools are listed and reached by an MCP client, each with its description and a
    /// schema that names set_settings's keys. Seen failing with the router left out of the join:
    /// get_settings was not in the tool list.
    #[test]
    fn the_settings_tools_are_listed_for_a_client() {
        let tools = Ps3300McpServer::tool_definitions();
        for (name, description) in [("get_settings", GET_SETTINGS), ("set_settings", SET_SETTINGS), ("list_audio_inputs", LIST_AUDIO_INPUTS)] {
            let t = tools.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("{name} is not listed"));
            assert_eq!(t.description.as_deref(), Some(description));
        }
        let set = tools.iter().find(|t| t.name == "set_settings").unwrap();
        let schema = serde_json::to_string(&set.input_schema).unwrap();
        for key in ["midi_port", "global_channel", "midi_mode", "echo_cancel", "sing_chords", "sing_pitch", "sing_key", "sing_meter", "talkbox_panels", "sloppy", "stage_character", "hear_vocoder", "loop_level_db", "output_delays_ms", "vocoder_character"] {
            assert!(schema.contains(key), "{key} in {schema}");
        }
        for (key, _) in WINDOW_ONLY {
            assert!(!set.input_schema["properties"].as_object().unwrap().contains_key(key), "refused key {key} is offered");
        }
    }

    /// set_settings refuses each key only the window changes, naming it and saying the window sets
    /// it, and saves nothing, even with a key it would take beside it. Seen failing with the
    /// refusal taken out: the call with mcp_port was answered as saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_settings_refuses_each_window_only_key_by_name() {
        let r = rig("refuse", None);
        for (key, value) in [
            ("mcp_port", json!(4400)),
            ("tool_profile", json!("core")),
            ("disk_budget_mb", json!(1)),
            ("presets_dir", json!(r.dir.0)),
            ("presets_dir", json!(r.dir.0.join("missing"))),
            ("presets_dir", json!("")),
            ("presets_dir", Value::Null),
            ("save_dirs", json!(["/tmp"])),
            ("speaker_saver", json!(false)),
            ("synth_input", json!({"device": "Test Mic", "channel": 1})),
            ("mic_input", json!({"device": "Test Mic", "channel": 1})),
            ("record_mic", json!(true)),
            ("vocoder_output", json!("Scarlett")),
        ] {
            let res = call(&r.server, "set_settings", json!({ key: value, "global_channel": 5 })).await;
            let said = text(&res);
            assert!(res.is_error == Some(true), "{key}: {said}");
            assert!(said.contains(key) && said.contains("the window sets it") && said.contains("Nothing was changed"), "{key}: {said}");
            assert!(window_only(key), "{key}");
        }
        assert!(!r.home.path().exists(), "nothing was saved");
        assert_eq!(r.server.engine().status().layout.global_channel, 0, "and the channel did not move");
        let both = text(&call(&r.server, "set_settings", json!({"mcp_port": 1, "save_dirs": []})).await);
        assert!(both.contains("mcp_port") && both.contains("save_dirs") && both.contains("sets them"), "{both}");
        for f in settings::FIELDS.iter().filter(|f| f.changed_by == ChangedBy::WindowOnly) {
            assert!(WINDOW_ONLY.iter().any(|(k, _)| *k == f.key), "{} is refused", f.key);
        }
        r.server.engine().shutdown();
    }

    /// A program cannot pick the output Vocoder speaks from: the refusal says where the person does,
    /// the log keeps it, nothing is saved, and get_settings says that only the window changes it.
    /// Seen failing with the key left out of the refusal: the call was answered as saved.
    #[tokio::test(flavor = "current_thread")]
    async fn only_the_window_picks_where_vocoder_is_heard() {
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("output", None);
        for device in ["Scarlett", ""] {
            let res = call(&r.server, "set_settings", json!({"vocoder_output": device, "vocoder_character": "giant"})).await;
            let said = text(&res);
            assert!(res.is_error == Some(true) && said.contains("vocoder_output"), "{device:?}: {said}");
            assert!(said.contains("Vocoder and loop output, under Audio in Settings") && said.contains("the window sets it"), "{device:?}: {said}");
        }
        assert_eq!(lines.with(&["WARN", "set_settings refused", "vocoder_output"]).len(), 2, "{:?}", lines.all());
        assert!(!r.home.path().exists(), "nothing was saved");
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(got["running"]["vocoder_output"], Value::Null, "{got:#}");
        let fields = got["fields"].as_array().unwrap();
        for f in fields {
            assert_eq!(f["changed_by"] == "window_only", window_only(f["key"].as_str().unwrap()), "{f}");
        }
        assert!(fields.iter().any(|f| f["key"] == "vocoder_output" && f["changed_by"] == "window_only"), "{got:#}");
        r.server.engine().shutdown();
    }

    /// The guide's Settings item names every setting that only the window changes, so a program
    /// reads that before it is refused. A key added to [`WINDOW_ONLY`] needs its words here. Seen
    /// failing on the older guide, which left out record_mic and vocoder_output.
    #[test]
    fn the_guide_names_every_setting_the_window_keeps() {
        let guide = crate::knowledge::ACOUSTIC_GUIDE.replace("\n  ", " ");
        let item = guide.lines().find(|l| l.starts_with("- Settings: ")).expect("the guide has a Settings item");
        let (_, kept) = item.split_once("with their channels and levels. ").expect("the window's settings follow the inputs");
        for (key, _) in WINDOW_ONLY {
            let words = match key {
                "synth_input" | "mic_input" => "both inputs",
                "record_mic" => "the microphone track",
                "vocoder_output" => "Vocoder and loop output",
                "mcp_port" => "assistant port",
                "tool_profile" => "the tool list",
                "disk_budget_mb" => "the disk budget",
                "presets_dir" | "save_dirs" => "the presets and save folders",
                "speaker_saver" => "the speaker saver",
                other => panic!("{other} has no words in this test"),
            };
            assert!(kept.contains(words), "the guide leaves out {key} ({words:?}): {kept}");
        }
    }

    /// A key a set_settings call may change is saved and, where it applies now, put into effect:
    /// the Global channel moves the engine, the MIDI mode waits for the next launch. A channel out
    /// of range is refused by name with nothing saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn set_settings_saves_and_applies_what_it_may() {
        let r = rig("apply", None);
        let res = call(&r.server, "set_settings", json!({"global_channel": 16, "midi_mode": "single"})).await;
        assert!(res.is_error != Some(true), "{}", text(&res));
        let saved = settings::load(r.home.path()).unwrap().settings;
        assert_eq!((saved.global_channel, saved.midi_mode), (16, MidiMode::Single));
        let until = Instant::now() + Duration::from_secs(2);
        while r.server.engine().status().layout.global_channel != 15 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(r.server.engine().status().layout.global_channel, 15, "{}", text(&res));
        assert!(text(&res).contains("at_next_launch") && text(&res).contains("midi_mode"), "{}", text(&res));
        let said = text(&call(&r.server, "set_settings", json!({"global_channel": 17})).await);
        assert!(said.contains("global_channel") && said.contains("Nothing was changed"), "{said}");
        assert_eq!(settings::load(r.home.path()).unwrap().settings, saved, "the refused call saved nothing");
        r.server.engine().shutdown();
    }

    /// A controller WAV temporarily takes the mic role. The virtual microphone
    /// should stay on its existing muted stream until the live input returns.
    #[tokio::test(flavor = "multi_thread")]
    async fn private_replay_keeps_the_muted_stream_and_blocks_unmute() {
        let r = rig("private-replay", None);
        let (synth, mut sw) = HubInput::synthetic("synth", 0, SR);
        let (mic, mut mw) = HubInput::synthetic("mic", 0, SR);
        sw.push(&[0.1; 480]);
        mw.push(&[0.2; 480]);
        r.hub.insert(Role::Synth, synth);
        r.hub.insert(Role::Mic, mic);
        r.hub.set_call_private(true);
        r.home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(|| vec![call::OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
            open: Box::new(|name, synth, voice, levels| {
                let o = call::CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                Ok(o)
            }),
            watch: false,
            installed: || false,
            default: || None,
        }));
        call(&r.server, "set_settings", json!({"call_output": {"on": true, "voice_mix": 0.3}})).await;
        let before = r.hub.call_status();
        assert!(before.live && before.private && !before.inputs_changed);
        let swap = crate::policy_tools::MicSwap::start(&r.hub, "one", vec![0.5; 160], 16_000).unwrap();
        assert!(r.hub.unmute_reviewed_call(&before).is_err());
        r.hub.check_call();
        assert_eq!(r.hub.call_status().stream_id, before.stream_id, "private replay reopened Call");
        call(&r.server, "set_settings", json!({"call_output": {"level": 0.5}})).await;
        let during = r.hub.call_status();
        assert_eq!((during.stream_id, during.level), (before.stream_id, 0.5));
        assert!(during.inputs_changed && during.private);
        assert!(r.hub.unmute_reviewed_call(&during).is_err());
        for (tool, field) in [("get_settings", "call_output_now"), ("list_audio_inputs", "call_output")] {
            let got: Value = serde_json::from_str(&text(&call(&r.server, tool, json!({})).await)).unwrap();
            assert_eq!(got[field]["private_replay"], true);
            assert_eq!(got[field]["voice_input"], "mic");
        }
        drop(swap);
        r.hub.check_call();
        let after = r.hub.call_status();
        assert_eq!(after.stream_id, before.stream_id);
        assert!(!after.inputs_changed && after.private);
        assert!(r.hub.unmute_reviewed_call(&during).is_err());
        r.hub.unmute_reviewed_call(&after).unwrap();
        r.server.engine().shutdown();
    }

    /// The call output by an agent or the command line: on starts it on the hub, a level change
    /// keeps the stream, off stops it, a level out of range saves nothing, and a device the hub
    /// reads as an input is saved but refused, saying why. get_settings and list_audio_inputs
    /// report it. Seen failing with "call_output" left out of `apply`: the file changed and
    /// nothing played.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_call_output_is_set_by_an_agent_and_refused_into_an_input() {
        let r = rig("call", None);
        let (synth, mut w) = HubInput::synthetic("microAUDIO 22", 0, SR);
        w.push(&[0.0; 480]);
        r.hub.insert(Role::Synth, synth);
        let outputs = vec![call::OutputDevice { name: "PS-3300 Call".into(), channels: 2 }, call::OutputDevice { name: "USB Mic".into(), channels: 2 }];
        r.home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(move || outputs.clone()),
            open: Box::new(|name, synth, voice, levels| {
                let o = call::CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                Ok(o)
            }),
            watch: false,
            installed: || false,
            default: || None,
        }));
        let said = text(&call(&r.server, "set_settings", json!({"call_output": {"on": true, "voice_mix": 0.3}})).await);
        assert!(said.contains("playing to PS-3300 Call"), "{said}");
        let first = r.hub.call_output().expect("the call output plays");
        assert_eq!(r.home.running().call_output, CallOutput { on: true, device: None, voice_mix: 0.3, level: 1.0 });

        call(&r.server, "set_settings", json!({"call_output": {"level": 0.5}})).await;
        assert!(Arc::ptr_eq(&first, &r.hub.call_output().unwrap()), "a level change keeps the stream");
        assert_eq!(first.levels().get(), (0.3, 0.5));

        let said = text(&call(&r.server, "set_settings", json!({"call_output": {"voice_mix": 1.5}})).await);
        assert!(said.contains("voice_mix 1.5") && said.contains("Nothing was changed"), "{said}");

        let got = text(&call(&r.server, "get_settings", json!({})).await);
        let got: Value = serde_json::from_str(&got).unwrap();
        assert_eq!(got["call_output_now"]["device"], json!("PS-3300 Call"), "{got}");
        let listed: Value = serde_json::from_str(&text(&call(&r.server, "list_audio_inputs", json!({})).await)).unwrap();
        assert_eq!(listed["outputs"][0]["name"], json!("PS-3300 Call"), "{listed}");
        assert_eq!(listed["call_driver"], json!("ready"), "a listed PS-3300 Call is ready: {listed}");

        // A saved voice_mix can be positive even when no direct mic reaches
        // the mixer. Report the actual effect and privacy through both tools.
        assert_eq!(listed["call_output"]["voice_mix"], json!(0.3_f32));
        assert!(listed["call_output"]["direct_mic_gain"].is_null());
        r.hub.set_call_private(true);
        let said = text(&call(&r.server, "set_settings", json!({"call_output": {"level": 0.6}})).await);
        assert!(said.contains("muted · PS-3300 Call") && !said.contains("playing to PS-3300 Call"), "{said}");
        let (mic, mut mw) = HubInput::synthetic("USB Mic", 0, SR);
        r.hub.insert(Role::Mic, mic);
        mw.push(&[0.; 480]);
        w.push(&[0.; 480]);
        let on = r.hub.start_vocoder(ps3300_audio::vocoder::Hear::plain(r.home.call_devices(), false)).unwrap();
        r.hub.voice_blend().unwrap().set(ps3300_audio::vocoder::VoiceBlend::SynthOnly);
        r.hub.check_call();
        for (tool, key) in [("get_settings", "call_output_now"), ("list_audio_inputs", "call_output")] {
            let report: Value = serde_json::from_str(&text(&call(&r.server, tool, json!({})).await)).unwrap();
            let state = &report[key];
            assert_eq!(state["private"], true);
            assert_eq!(state["inputs_changed"], false);
            assert_eq!(state["vocoder_mix"], json!({"blend":"synth_only","fine_articulation":false}));
            assert_eq!(state.get("direct_mic_gain"), Some(&Value::Null));
        }
        drop(on);
        r.hub.check_call();
        assert!(r.hub.call_status().private);
        assert_eq!(r.hub.call_status().direct_mic_gain, Some(0.3));

        call(&r.server, "set_settings", json!({"call_output": {"on": false}})).await;
        assert!(r.hub.call_output().is_none());

        r.hub.insert(Role::Mic, HubInput::synthetic("USB Mic", 0, SR).0);
        let said = text(&call(&r.server, "set_settings", json!({"call_output": {"on": true, "device": "USB"}})).await);
        assert!(said.contains("not_in_effect") && said.contains("feed it back"), "{said}");
        assert!(r.hub.call_output().is_none(), "nothing plays into the mic");
        assert!(r.hub.call_status().problem.unwrap().contains("USB Mic is the hub's mic input"));
        r.server.engine().shutdown();
    }

    /// A room microphone named as the synth input is used, since a name is no proof, and the answer
    /// and get_settings say what it looks like; so does an input that may hold others inside it
    /// while the call output plays. The synth's interface gets neither. Seen failing with the notes
    /// left out of `SettingsHome::switch`, then of `settings_answer`.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_input_that_looks_wrong_is_used_and_warned_about() {
        let r = rig("room-mic", None);
        let changed = r.home.change(r.server.engine(), "the window", |s| {
            s.synth_input = Some(AudioInput { device: Some("USB Mic".into()), channel: 1 });
        }).unwrap();
        let said = changed.applied[0].1.as_ref().unwrap();
        assert!(said.contains("USB Mic channel 1 at") && said.contains("Warning: the synth input USB Mic channel 1 looks like a microphone"), "{said}");
        assert_eq!(r.hub.input(Role::Synth).unwrap().device, "USB Mic", "used as asked");
        let settings = || async { serde_json::from_str::<Value>(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap() };
        let got = settings().await;
        assert!(got["synth_input_warning_now"].as_str().is_some_and(|w| w.contains("looks like a microphone")), "{got}");

        let changed = r.home.change(r.server.engine(), "the window", |s| {
            s.synth_input = Some(AudioInput { device: Some("microAUDIO 22".into()), channel: 1 });
        }).unwrap();
        let said = changed.applied[0].1.as_ref().unwrap();
        assert!(said.contains("microAUDIO 22 channel 1 at") && !said.contains("Warning"), "{said}");
        assert!(settings().await["synth_input_warning_now"].is_null());

        r.home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(|| vec![call::OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
            open: Box::new(|name, synth, voice, levels| {
                let o = call::CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                Ok(o)
            }),
            watch: false,
            installed: || false,
            default: || None,
        }));
        call(&r.server, "set_settings", json!({"call_output": {"on": true}})).await;
        let changed = r.home.change(r.server.engine(), "the window", |s| {
            s.mic_input = Some(AudioInput { device: Some("Aggregate Device".into()), channel: 1 });
        }).unwrap();
        let said = changed.applied[0].1.as_ref().unwrap();
        assert!(said.contains("Warning: the mic input Aggregate Device may hold other devices"), "{said}");
        assert!(r.hub.call_output().is_some() && r.hub.input(Role::Mic).is_some_and(|m| m.device == "Aggregate Device"), "neither is refused");
        r.server.engine().shutdown();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn voice_spread_is_saved_recalled_and_present_in_the_vocoder_plan() {
        let r = rig("voice-spread", None);
        let args = json!({"voice": {"start_from": "clear", "voice_spread": true, "choir": 44, "save_as": "Fan"}});
        let reply = call(&r.server, "set_settings", args).await;
        assert!(r.home.running().voice().voice_spread, "{}", text(&reply));
        let plan = || async {
            let said = text(&call(&r.server, "run_policy", json!({"factory": "vocoder", "dry_run": true})).await);
            serde_json::from_str::<Value>(&said).unwrap()["plan"]["vocoder_voice"]["voice_spread"].clone()
        };
        assert_eq!(plan().await, json!(true));
        call(&r.server, "set_settings", json!({"voice": {"voice_spread": false}})).await;
        assert!(plan().await.is_null());
        assert_eq!(r.home.running().voice().choir, 44);
        call(&r.server, "set_settings", json!({"voice": {"start_from": "Fan"}})).await;
        assert_eq!(plan().await, json!(true));
    }

    /// Echo cancelling by an agent or the command line: a preset by name, or one value by hand,
    /// which means custom and keeps the others. A value out of range saves nothing. Seen failing
    /// with "echo_cancel" left out of what runs: the file changed and the run did not.
    #[tokio::test(flavor = "multi_thread")]
    async fn echo_cancelling_is_set_by_preset_or_by_hand() {
        let r = rig("echo", None);
        let said = text(&call(&r.server, "set_settings", json!({"echo_cancel": {"preset": "big_room"}})).await);
        assert!(said.contains("echoes up to 250 ms"), "{said}");
        assert_eq!(r.home.running().echo_cancel.preset, EchoPreset::BigRoom);
        call(&r.server, "set_settings", json!({"echo_cancel": {"amount_pct": 60}})).await;
        let by_hand = EchoCancel { preset: EchoPreset::Custom, amount_pct: 60, ..EchoCancel::default() };
        assert_eq!(r.home.running().echo_cancel, by_hand);
        let said = text(&call(&r.server, "set_settings", json!({"echo_cancel": {"longest_ms": 900}})).await);
        assert!(said.contains("longest_ms 900") && said.contains("Nothing was changed"), "{said}");
        assert_eq!(settings::load(r.home.path()).unwrap().settings.echo_cancel, by_hand);
        // Sing's chords are set the same way, and a factory sing takes them. Seen failing with
        // Quick given Steady's times.
        call(&r.server, "set_settings", json!({"sing_chords": "quick"})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "sing", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["change_ms"], json!(40.0), "{plan}");
        // The pitch too, as sung until set. Seen failing with it left out of the settings that run.
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["pitch"], json!("sung"), "{plan}");
        call(&r.server, "set_settings", json!({"sing_pitch": "corrected"})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "sing", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["pitch"], json!("corrected"), "{plan}");
        // The key too. Seen failing with it left out of the settings that run.
        call(&r.server, "set_settings", json!({"sing_key": {"tonic": "F#", "scale": "minor"}})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "sing", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["key"], json!({"tonic": "F#", "scale": "minor"}), "{plan}");
        // Auto needs no tonic, and get_settings shows no key found while no Sing runs. Seen
        // failing with the tonic required: the call refused.
        let said = text(&call(&r.server, "set_settings", json!({"sing_key": {"scale": "auto"}})).await);
        assert!(said.contains("auto"), "{said}");
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "sing", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["key"]["scale"], json!("auto"), "{plan}");
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!((got["running"]["sing_key"]["scale"].clone(), got["sing_key_found_now"].clone()), (json!("auto"), Value::Null), "{got}");
        // The key a Sing found is what it heard of the person's voice. A program gets it only while
        // the person lets programs record the microphone. Seen failing with the permission not asked:
        // "C# minor" came back with Allow recording off.
        r.server.engine().set_policy_status(Some(ps3300_midi::PolicyStatus {
            guard_job: None,
            name: "sing".into(),
            started_ms: 0,
            duration_ms: None,
            pipeline_median_ms: None,
            pipeline_p95_ms: None,
            latency_samples: 0,
            estimate_voice_to_synth_ms: None,
            ccs_sent: 0,
            from_window: true,
            echo: None,
            sing_key_found: Some("C# minor".into()),
            sing_beat: None,
            voice_trim_db: None,
            voice_over_gate_db: None,
            voice_spread: None,
            keys_wait_for_voice: false,
            panels_off: None,
            phrase: None,
        }));
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(got["sing_key_found_now"], Value::Null, "the key a person's Sing heard went to a program: {got}");
        r.hub.agent_record_mic.set_from_window(true);
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(got["sing_key_found_now"], json!("C# minor"), "{got}");
        r.hub.agent_record_mic.set_from_window(false);
        r.server.engine().set_policy_status(None);
        // The meter: a sing takes it, get_settings shows it, and a meter Sing has no beats for
        // is refused with nothing saved. Seen failing with it left out of the dry run's plan.
        call(&r.server, "set_settings", json!({"sing_meter": {"beats": 3, "bpm": 135}})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "sing", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sung_notes"]["meter"], json!({"beats": 3, "bpm": 135}), "{plan}");
        let said = text(&call(&r.server, "set_settings", json!({"sing_meter": {"beats": 5, "bpm": 135}})).await);
        assert!(said.contains("beats 5") && said.contains("Nothing was changed"), "{said}");
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(got["running"]["sing_meter"], json!({"beats": 3, "bpm": 135}), "{got}");
        // Sloppy: every factory mode takes it, off leaves the plan without it, and an amount over
        // 100 is refused with nothing saved. Seen failing with `sloppy` left out of the settings
        // that run: the dry run's plan had none.
        let loose = json!({"on": true, "amount_pct": 70, "seed": 4});
        call(&r.server, "set_settings", json!({"sloppy": loose})).await;
        for factory in ["chirp", "weird", "talkbox"] {
            let plan = text(&call(&r.server, "run_policy", json!({"factory": factory, "dry_run": true})).await);
            assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sloppy"], loose, "{factory}: {plan}");
        }
        let said = text(&call(&r.server, "set_settings", json!({"sloppy": {"on": true, "amount_pct": 140, "seed": 4}})).await);
        assert!(said.contains("amount_pct 140") && said.contains("Nothing was changed"), "{said}");
        let got: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(got["running"]["sloppy"], loose, "{got}");
        call(&r.server, "set_settings", json!({"sloppy": {"on": false, "amount_pct": 70, "seed": 4}})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "chirp", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["sloppy"], Value::Null, "{plan}");
        // Who Vocoder speaks as, which a factory vocoder takes.
        call(&r.server, "set_settings", json!({"vocoder_character": "giant"})).await;
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "vocoder", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["vocoder_voice"]["formant"].as_f64().map(|x| x < 1.0), Some(true), "{plan}");
        // Its dials: moved over the voice there is, blended, kept by name and refused whole.
        let voiced = |said: &str| serde_json::from_str::<Value>(said).unwrap()["settings"].clone();
        let said = text(&call(&r.server, "set_settings", json!({"voice": {"machine": 60, "save_as": "Bright"}})).await);
        let giant = json!({"words": 100, "size": -100, "machine": 60, "choir": 0, "breath": 0, "strange": 0});
        assert_eq!((&voiced(&said)["vocoder_mix"], &voiced(&said)["vocoder_voices"][0]["name"]), (&giant, &json!("Bright")), "{said}");
        assert!(said.contains("Bright; a Vocoder running"), "{said}");
        let plan = text(&call(&r.server, "run_policy", json!({"factory": "vocoder", "dry_run": true})).await);
        assert!(plan.contains("machine 60"), "{plan}");
        let said = text(&call(&r.server, "set_settings", json!({"voice": {"start_from": "small", "blend_with": "bright", "blend_pct": 25}})).await);
        assert_eq!(voiced(&said)["vocoder_mix"], json!({"words": 100, "size": 50, "machine": 15, "choir": 0, "breath": 0, "strange": 0}), "{said}");
        for (bad, why) in [
            (json!({"start_from": "nobody", "forget": "Bright"}), "no voice is called"),
            (json!({"forget": "Bright", "breath": 101}), "breath 101"),
            (json!({"blend_pct": 10}), "needs blend_with"),
            (json!({"save_as": "Storm"}), "built-in"),
        ] {
            let said = text(&call(&r.server, "set_settings", json!({"voice": bad})).await);
            assert!(said.contains(why) && said.contains("Nothing was changed"), "{said}");
        }
        // A recording's tone: read, carried to the plan, turned down, kept by a dial, dropped.
        r.hub.agent_read_mic.set_from_window(true);
        let server = r.server.clone().with_capture_jail(ps3300_core::save_jail::SaveJail::new("sounds_like", Some(r.dir.0.clone()), vec![]).require_extension("wav"));
        let mut seed = 1u32;
        let hiss: Vec<f32> = (0..48_000 * 6)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                0.2 * (seed as f32 / u32::MAX as f32 - 0.5)
            })
            .collect();
        for (name, x) in [("hiss.wav", &hiss[..]), ("short.wav", &hiss[..48_000])] {
            ps3300_audio::wav::write_mono(&r.dir.0.join(name), x, 48_000).unwrap();
        }
        for (bad, why) in [
            (json!({"sounds_like": "none.wav"}), "approved input folder"),
            (json!({"sounds_like": "/etc/passwd.wav"}), "approved input folder"),
            (json!({"sounds_like": "short.wav"}), "needs 5 s"),
            (json!({"sounds_like": "hiss.wav", "sounds_like_pct": 101}), "sounds_like_pct 101"),
            (json!({"sounds_like_pct": 50}), "needs sounds_like"),
        ] {
            let said = text(&call(&server, "set_settings", json!({"voice": bad})).await);
            assert!(said.contains(why) && said.contains("Nothing was changed"), "{said}");
        }
        call(&server, "set_settings", json!({"voice": {"start_from": "clear", "sounds_like": "hiss.wav"}})).await;
        let like = || r.home.running().voice().like;
        let tone = like().unwrap().tone;
        // White noise has as much in one place as in another.
        assert!(like().unwrap().pct == 100 && tone.0.iter().all(|b| *b >= -6), "{:?}", tone.0);
        let plan = text(&call(&server, "run_policy", json!({"factory": "vocoder", "dry_run": true})).await);
        assert_eq!(serde_json::from_str::<Value>(&plan).unwrap()["plan"]["vocoder_voice"]["like"]["tone"], json!(tone), "{plan}");
        call(&server, "set_settings", json!({"voice": {"sounds_like_pct": 40, "machine": 10}})).await;
        assert_eq!(like(), Some(Like { tone, pct: 40 }));
        call(&server, "set_settings", json!({"voice": {"sounds_like": ""}})).await;
        assert_eq!((like(), r.home.running().voice().machine), (None, 10));
        let said = text(&call(&r.server, "set_settings", json!({"vocoder_character": "choir", "voice": {"forget": "Bright"}})).await);
        assert_eq!((&voiced(&said)["vocoder_mix"], &voiced(&said)["vocoder_voices"]), (&Value::Null, &json!([])), "{said}");
        assert_eq!(r.home.running().voice(), VocoderCharacter::Choir.mix());
        r.server.engine().shutdown();
    }

    /// Only the window may move or reset the library. Both changes take effect immediately
    /// for the server and for a clone the window already holds.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_presets_folder_moves_the_library_the_window_and_the_server_share() {
        let r = rig("presets", None);
        let window = r.home.library();
        let elsewhere = r.dir.0.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let preset = ps3300_core::preset::PresetFile::from_hardware("Far Pad", "", &ps3300_core::HardwarePatch::default());
        std::fs::write(elsewhere.join("Far_Pad.ps3300.json"), preset.to_json()).unwrap();
        let listed = |r: &CallToolResult| -> Vec<String> {
            let v: Value = serde_json::from_str(&text(r)).unwrap();
            v["presets"].as_array().map(|a| a.iter().filter_map(|p| p["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
        };
        assert!(!listed(&call(&r.server, "list_presets", json!({})).await).contains(&"Far Pad".to_string()));

        let missing = r.dir.0.join("missing");
        let err = r.home.change(r.server.engine(), "the window", |s| s.presets_dir = Some(missing)).unwrap_err();
        assert!(err.contains("not an existing folder"), "{err}");
        assert!(!r.home.path().exists());

        r.home.change(r.server.engine(), "the window", |s| s.presets_dir = Some(elsewhere.clone())).unwrap();
        let now = call(&r.server, "list_presets", json!({})).await;
        assert!(listed(&now).contains(&"Far Pad".to_string()), "{}", text(&now));
        assert_eq!(&*window.dir, elsewhere.as_path(), "the window's library moved with the server's");
        let v: Value = serde_json::from_str(&text(&call(&r.server, "get_settings", json!({})).await)).unwrap();
        assert_eq!(v["presets_folder"], elsewhere.display().to_string());

        let before = std::fs::read(r.home.path()).unwrap();
        let res = call(&r.server, "set_settings", json!({"presets_dir": ""})).await;
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        assert!(text(&res).contains("the window sets it"));
        assert_eq!(std::fs::read(r.home.path()).unwrap(), before);
        assert_eq!(r.home.running().presets_dir.as_deref(), Some(elsewhere.as_path()));
        assert_eq!(&*window.dir, elsewhere.as_path());

        r.home.change(r.server.engine(), "the window", |s| s.presets_dir = None).unwrap();
        assert!(r.home.saved().presets_dir.is_none() && r.home.running().presets_dir.is_none());
        assert_eq!(&*window.dir, r.dir.0.join("presets").as_path(), "back to the folder found beside the program");
        r.server.engine().shutdown();
    }

    /// A microphone set through the settings opens at once, so the window's Stage switch can start
    /// a talkbox with no key voice, which was refused for want of a mic before. A device that fails
    /// to open leaves the mic as it was and says so. Seen failing with the live step skipped for
    /// the microphone: Talkbox was still refused for no mic input after the change was saved.
    /// The other tests here were each seen failing too: with the window-only refusal taken out
    /// (mcp_port was answered as saved), and with the dropped keys not logged (no warning).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_mic_set_in_the_settings_lets_stage_talkbox_start() {
        let r = rig("talkbox", None);
        let window = r.server.new_session();
        let talkbox = || {
            let mode = policy::stage_mode("talkbox", 0.0, SingChords::Steady).expect("talkbox is a Stage mode");
            Policy::new(policy::PolicySpec { key_voice: None, ..mode }).unwrap()
        };
        let refused = window.start_window_policy(talkbox(), Duration::from_secs(5)).unwrap_err();
        assert!(refused.contains("no mic input"), "{refused}");

        let c = r.home.change(r.server.engine(), "the window", |s| s.mic_input = Some(AudioInput { device: Some("USB Mic".into()), channel: 1 })).unwrap();
        assert_eq!(c.saved, vec!["mic_input"]);
        let id = window.start_window_policy(talkbox(), Duration::from_secs(5)).expect("Talkbox starts with the mic the settings opened");
        assert!(window.stop_window_policy(&id, "test over"));
        assert!(c.applied[0].1.is_ok(), "{c:?}");
        assert_eq!(r.hub.input(Role::Mic).map(|i| i.device.clone()).as_deref(), Some("USB Mic"));

        let c = r.home.change(r.server.engine(), "the window", |s| s.mic_input = Some(AudioInput { device: Some("Missing".into()), channel: 1 })).unwrap();
        let why = c.applied[0].1.clone().unwrap_err();
        assert!(why.contains("stays as it was") && why.contains("Missing"), "{why}");
        assert_eq!(r.hub.input(Role::Mic).map(|i| i.device.clone()).as_deref(), Some("USB Mic"), "the working mic stays");
        assert_eq!(r.home.running().mic_input.and_then(|m| m.device).as_deref(), Some("USB Mic"), "what runs is what is open");
        r.server.engine().shutdown();
    }

    /// With no microphone set, a voice mode opens the default input and saves it; one that is set
    /// but missing is refused by name and stays the setting.
    #[test]
    fn a_voice_mode_opens_the_default_mic_and_never_swaps_a_chosen_one() {
        let r = rig("open-mic", None);
        assert!(!r.home.mic_is_live());
        let what = r.home.open_mic(r.server.engine()).unwrap();
        assert!(what.contains("USB Mic"), "not the synth's interface, which is first in the list: {what}");
        assert!(r.hub.input(Role::Mic).is_some());
        assert_eq!(r.home.saved().mic_input, Some(AudioInput { device: None, channel: 1 }));
        r.server.engine().shutdown();

        let r = rig("open-mic-missing", Some(r#"{"mic_input": {"device": "Missing", "channel": 1}}"#));
        let why = r.home.open_mic(r.server.engine()).unwrap_err();
        assert!(why.contains("Missing") && why.contains("Settings"), "{why}");
        assert!(r.hub.input(Role::Mic).is_none());
        assert_eq!(r.home.saved().mic_input.and_then(|m| m.device).as_deref(), Some("Missing"));
        r.server.engine().shutdown();
    }

    /// The character Chirp's keys perform is a setting. It starts as chirp; a name no character
    /// has is refused with the names there are, logged, and nothing saved; one learned here from
    /// a built WAV is taken, saved and running, and the factory chirp of run_policy then carries
    /// it on LEFT, steered by the keys, while another factory carries none. With its file
    /// removed the setting stands, Chirp's plan names chirp, a warning says why, and get_settings
    /// says the same under stage_character_now. Seen failing three ways: with the tool's check
    /// against the folder taken out (set_settings saved the unknown whale), with `stage_character` left out of the
    /// edit (saved was [], not ["stage_character"]), and with `cast_for` handing the saved name
    /// on unchecked (run_policy refused the missing chirper).
    #[tokio::test]
    async fn chirp_plays_the_character_the_setting_names_and_chirp_once_it_is_gone() {
        use ps3300_core::save_jail::SaveJail;
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("stage-character", None);
        r.hub.agent_read_mic.set_from_window(true);
        let dir = r.dir.0.clone();
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        crate::character_tools::tests::chirps(&dir.join("recordings/chirps.wav"), 28);
        let server = r
            .server
            .clone()
            .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"));
        let got = |answer: &CallToolResult| serde_json::from_str::<Value>(&text(answer)).unwrap_or_else(|e| panic!("{e}: {}", text(answer)));
        let now = got(&call(&server, "get_settings", json!({})).await);
        assert_eq!((now["running"]["stage_character"].clone(), now["stage_character_now"].clone()), (json!("chirp"), json!({"plays": "chirp", "fell_back_because": null})), "{now}");
        assert!(now["fields"].as_array().unwrap().iter().any(|f| f["key"] == "stage_character" && f["applies"] == "now" && f["changed_by"] == "anyone"), "{now:#}");

        // A name no character has, and one no character could have: refused, logged, not saved.
        let said = text(&call(&server, "set_settings", json!({"stage_character": "whale"})).await);
        let missing = "no character named \"whale\" (there is: chirp, Bright, Low, Bramble)";
        assert!(said.contains(&format!("stage_character: {missing}. Nothing was changed")), "{said}");
        assert_eq!(lines.with(&["WARN", "set_settings refused", missing]).len(), 1, "{:?}", lines.all());
        let said = text(&call(&server, "set_settings", json!({"stage_character": "No Such!"})).await);
        assert!(said.contains("stage_character:") && said.contains("Nothing was changed"), "{said}");
        assert_eq!(r.home.saved().stage_character, "chirp");

        // The saved spelling stays available for an exact learned match. Playback identifies the built-in.
        for (alias, canonical) in [("bright", "Bright"), ("low", "Low"), ("LOW", "Low")] {
            let said = got(&call(&server, "set_settings", json!({"stage_character": alias})).await);
            assert_eq!(said["saved"], json!(["stage_character"]), "{said}");
            let now = got(&call(&server, "get_settings", json!({})).await);
            assert_eq!(now["saved"]["stage_character"], alias, "{now}");
            assert_eq!(now["stage_character_now"], json!({"plays": canonical, "fell_back_because": null}), "{now}");
            let run = got(&call(&server, "run_policy", json!({"factory": "chirp", "dry_run": true})).await);
            assert_eq!(run["policy"]["character"]["name"], canonical, "{run}");
        }

        // Learned here, it is taken, by its name with the spaces around it dropped.
        let learned = got(&call(&server, "learn_character", json!({"name": "chirper", "files": ["chirps"]})).await);
        assert_eq!(learned["chirp_plays_it_with"], json!({"set_settings": {"stage_character": "chirper"}}), "{learned}");
        let said = got(&call(&server, "set_settings", json!({"stage_character": " chirper "})).await);
        assert_eq!(said["saved"], json!(["stage_character"]), "{said}");
        assert!(said["in_effect_now"]["stage_character"].as_str().is_some_and(|s| s.starts_with("chirper; Chirp running from the window's Stage takes it now")), "{said}");
        assert_eq!((r.home.saved().stage_character.as_str(), r.home.running().stage_character.as_str()), ("chirper", "chirper"));
        let now = got(&call(&server, "get_settings", json!({})).await);
        assert_eq!(now["stage_character_now"], json!({"plays": "chirper", "fell_back_because": null}), "{now}");
        let chirp = got(&call(&server, "run_policy", json!({"factory": "chirp", "dry_run": true})).await);
        assert_eq!(chirp["policy"]["character"], json!({"name": "chirper", "panel": 1, "steer": "keys"}), "{chirp}");
        let weird = got(&call(&server, "run_policy", json!({"factory": "weird", "dry_run": true})).await);
        assert_eq!(weird["policy"]["character"], Value::Null, "{weird}");
        // Warn lines only: the handshake logs the server's instructions at INFO, and they name a factory.
        assert!(lines.with(&["WARN", "factory chirp"]).is_empty(), "nothing fell back yet: {:?}", lines.with(&["WARN"]));

        // Its file removed: the setting stands, Chirp plays chirp, and both say why.
        std::fs::remove_file(dir.join("characters/chirper.json")).unwrap();
        let chirp = got(&call(&server, "run_policy", json!({"factory": "chirp", "dry_run": true})).await);
        assert_eq!(chirp["policy"]["character"], json!({"name": "chirp", "panel": 1, "steer": "keys"}), "{chirp}");
        let why = "no character named \"chirper\" (there is: chirp, Bright, Low, Bramble): Chirp plays chirp";
        assert_eq!(lines.with(&["WARN", "factory chirp: stage_character \"chirper\" is not played", why]).len(), 1, "{:?}", lines.all());
        let now = got(&call(&server, "get_settings", json!({})).await);
        assert_eq!((now["saved"]["stage_character"].clone(), now["stage_character_now"].clone()), (json!("chirper"), json!({"plays": "chirp", "fell_back_because": why})), "{now}");
        r.server.engine().shutdown();
    }

    /// The factory chirp_voice performs the character the setting names, as chirp does: one
    /// learned here and set is the one run_policy's chirp_voice carries on LEFT, with the switch
    /// it performs by and that switch's key. With its file removed chirp stands in, and a warning
    /// names the factory and says why. Seen failing twice: with `policy::factory_casts` true for
    /// chirp alone, so the saved name went on unchecked (run_policy refused the missing chirper),
    /// and with the warning made to fire while the character still loads ("nothing fell back
    /// yet", with the warn line listed).
    #[tokio::test]
    async fn chirp_voice_performs_the_character_the_setting_names_and_chirp_once_it_is_gone() {
        use ps3300_core::save_jail::SaveJail;
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("voice-character", None);
        r.hub.agent_read_mic.set_from_window(true);
        let dir = r.dir.0.clone();
        std::fs::create_dir_all(dir.join("recordings")).unwrap();
        crate::character_tools::tests::chirps(&dir.join("recordings/chirps.wav"), 28);
        let server = r
            .server
            .clone()
            .with_capture_jail(SaveJail::new("capture_last", Some(dir.join("recordings")), vec![]).require_extension("wav"));
        let got = |answer: &CallToolResult| serde_json::from_str::<Value>(&text(answer)).unwrap_or_else(|e| panic!("{e}: {}", text(answer)));
        got(&call(&server, "learn_character", json!({"name": "chirper", "files": ["chirps"]})).await);
        let said = got(&call(&server, "set_settings", json!({"stage_character": "chirper"})).await);
        assert_eq!(said["saved"], json!(["stage_character"]), "{said}");
        // The character's name, the switch it performs by, and the key that switch holds for it.
        let cast = |v: &Value| [v["policy"]["character"]["name"].clone(), v["policy"]["character"]["when"].clone(), v["plan"]["character_by_switch"].clone()];
        // Each character's own home key: the made one's from its file, and chirp's 90.
        let home = ps3300_core::learned::find("chirper", server.characters.as_ref()).unwrap().home_key();
        assert_eq!(home, 84, "the knobs reach the made character whole from 84");
        let by_voice = |key: u8| [json!({"switch": "voice", "on": true}), json!({"switch": "voice", "key": key})];
        let run = got(&call(&server, "run_policy", json!({"factory": "chirp_voice", "dry_run": true})).await);
        assert_eq!(cast(&run)[0], json!("chirper"), "{run}");
        assert_eq!(cast(&run)[1..], by_voice(home), "{run}");
        assert!(lines.with(&["WARN", "factory chirp_voice"]).is_empty(), "nothing fell back yet: {:?}", lines.with(&["WARN"]));

        std::fs::remove_file(dir.join("characters/chirper.json")).unwrap();
        let run = got(&call(&server, "run_policy", json!({"factory": "chirp_voice", "dry_run": true})).await);
        assert_eq!(cast(&run)[0], json!("chirp"), "{run}");
        assert_eq!(cast(&run)[1..], by_voice(90), "{run}");
        let why = "no character named \"chirper\" (there is: chirp, Bright, Low, Bramble): Chirp plays chirp";
        assert_eq!(lines.with(&["WARN", "factory chirp_voice: stage_character \"chirper\" is not played", why]).len(), 1, "{:?}", lines.all());
        r.server.engine().shutdown();
    }

    /// A file with a key this build does not know loads the rest and logs a warning naming the
    /// key; get_settings then shows the values that loaded, each setting's terms, and the disk
    /// budget and save folders as the parts that use them read them. Seen failing with the dropped
    /// keys not logged: no warning named "volume_knob".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_with_an_unknown_key_loads_the_rest_with_a_warning() {
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("unknown", Some(r#"{"global_channel": 7, "volume_knob": 11, "midi_mode": "multi"}"#));
        let warned = lines.with(&["WARN", "volume_knob"]);
        assert_eq!(warned.len(), 1, "{:?}", lines.all());
        assert!(warned[0].contains("ignored"), "{warned:?}");
        assert_eq!(r.home.running().global_channel, 7, "the rest loaded");
        let answer = text(&call(&r.server, "get_settings", json!({})).await);
        let v: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(v["saved"]["global_channel"], 7);
        assert_eq!(v["saved"]["midi_mode"], "multi");
        assert!(v["fields"].as_array().unwrap().iter().any(|f| f["key"] == "mcp_port" && f["changed_by"] == "window_only"), "{v:#}");
        let presets = v["fields"].as_array().unwrap().iter().find(|f| f["key"] == "presets_dir").unwrap();
        assert_eq!(presets["applies"], "now");
        assert_eq!(presets["changed_by"], "window_only");
        assert_eq!(v["running"]["disk_budget_mb"], crate::retention::Policy::from_env().budget_bytes / (1024 * 1024));
        assert_eq!(v["speaker_saver"]["on"], true);
        r.server.engine().shutdown();
    }

    /// list_audio_inputs lists the devices with their channel counts and what is open, with a
    /// level, and opens nothing. The outputs are the home's too, so no test waits on this machine's
    /// audio. Seen failing with the home's outputs left out of the answer.
    #[tokio::test(flavor = "multi_thread")]
    async fn list_audio_inputs_names_devices_and_what_is_open() {
        let r = rig("list", None);
        let (input, mut w) = HubInput::synthetic("microAUDIO 22", 1, SR);
        w.push(&vec![0.5; SR as usize / 2]);
        r.hub.insert(Role::Synth, input);
        let v: Value = serde_json::from_str(&text(&call(&r.server, "list_audio_inputs", json!({})).await)).unwrap();
        assert_eq!(v["devices"][1], json!({"name": "USB Mic", "channels": 1}));
        assert_eq!(v["outputs"], json!([{"name": "Test Speakers", "channels": 2}]));
        assert_eq!(v["synth_input"]["channel"], 2);
        let level = v["synth_input"]["level_dbfs"].as_f64().unwrap();
        assert!((level + 6.0).abs() < 0.5, "a 0.5 level reads about -6 dBFS: {level}");
        assert!(v["mic_input"].is_null(), "no mic was opened: {v:#}");
        r.server.engine().shutdown();
    }

    /// A launch flag holds its setting for the run, and a change put into effect since takes the
    /// key off, so get_settings says the person's latest choice runs. A next-launch setting stays
    /// held by its flag.
    #[test]
    fn a_change_in_effect_takes_its_key_off_the_flagged_list() {
        let dir = Dir::new("flagged");
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (open, _writers) = opener();
        let found = dir.0.join("presets");
        let presets: Arc<PresetsFolder> = Arc::new(move |p: Option<&Path>| p.map_or_else(|| found.clone(), Path::to_path_buf));
        let flags = Flags { global_channel: Some(3), mcp_port: Some(4500), ..Flags::default() };
        let home = SettingsHome::load(dir.0.join(settings::FILE_NAME), &flags, Reach { hub: Arc::new(AudioHub::new()), open, list: devices(), presets });
        assert_eq!(home.flagged(), ["global_channel", "mcp_port"]);
        home.change(&engine, "the window", |s| {
            s.global_channel = 9;
            s.mcp_port = 4600;
        })
        .unwrap();
        assert_eq!(home.flagged(), ["mcp_port"]);
        assert_eq!(home.running().global_channel, 9);
        engine.shutdown();
    }

    /// set_settings passes admit, so a recorded session's log keeps it; a replay never repeats it,
    /// since saved settings outlive the session. Seen failing with its arm taken out of the
    /// replay's list: the plan ran it as a step.
    #[test]
    fn a_replay_never_changes_the_settings() {
        assert!(crate::session_tools::logged("set_settings", None));
        let m: crate::session_tools::Manifest = serde_json::from_value(json!({
            "format": "ps3300-session", "version": 1, "name": "t", "state": "stopped", "started_unix_ms": 0,
            "duration_s": 1.0, "recorded_by": "t", "unit": null, "firmware": null, "midi_mode": null,
            "calibration": null, "latest_calibration_age_s": null, "start_patch": {}, "stems": [], "stems_note": "",
            "events": [{"seq": 1, "tool": "set_settings", "session": "s", "offset_s": 0.1, "unix_ms": 0,
                "duration_ms": 0, "arguments": {"global_channel": 5}, "is_error": false}],
        }))
        .unwrap();
        let plan = crate::session_tools::plan_replay(&m, &|_| false).unwrap();
        assert!(plan.steps.is_empty(), "{:?}", plan.steps.len());
        assert_eq!(plan.unreplayable.iter().map(|(_, t, _)| t.as_str()).collect::<Vec<_>>(), ["set_settings"]);
    }

    #[test]
    fn detect_again_keeps_a_temporary_port_choice_without_saving_it() {
        let r = rig("retry-port", Some(r#"{"midi_port":"old output"}"#));
        let e = r.server.engine();
        let before = std::fs::read(r.home.path()).unwrap();
        for port in [Some("PS-3300 SOUND".to_owned()), None] {
            e.select_port(port.clone()).unwrap();
            r.home.detect_again(e).unwrap();
            assert_eq!(e.status().port_override, port);
            assert_eq!(r.home.running().midi_port.as_deref(), Some("old output"));
            assert_eq!(std::fs::read(r.home.path()).unwrap(), before);
        }
        e.shutdown();
        assert!(r.home.detect_again(e).is_err());
    }

    /// At a first launch the window keeps the file when its Settings close, so the next launch is
    /// none; a file already there is left as it is.
    #[test]
    fn keep_file_writes_the_file_only_when_there_is_none() {
        let r = rig("keep", None);
        assert!(!r.home.found_at_launch() && !r.home.path().exists());
        assert_eq!(r.home.keep_file(), Ok(true));
        assert_eq!(settings::load(r.home.path()).unwrap(), settings::Loaded { found: true, ..Default::default() });
        std::fs::write(r.home.path(), "{\"global_channel\": 4}\n").unwrap();
        assert_eq!(r.home.keep_file(), Ok(false));
        assert_eq!(std::fs::read_to_string(r.home.path()).unwrap(), "{\"global_channel\": 4}\n");
        r.server.engine().shutdown();
    }

    #[tokio::test]
    async fn stage_voice_preview_works_before_play_and_never_replaces_a_saved_name() {
        let r = rig("voice-names", None);
        let kept = VoiceMix { size: 23, ..Default::default() };
        r.home.change(r.server.engine(), "window", |s| {
            s.set_voice(kept);
            voice_mix::save(&mut s.vocoder_voices, "chrome choir", kept).unwrap();
        }).unwrap();
        let file = std::fs::read(r.home.path()).unwrap();
        let patch = r.server.engine().live_patch();
        let get = |args| async { serde_json::from_str::<Value>(&text(&call(&r.server, "get_settings", args).await)).unwrap() };
        let start = get(json!({})).await;
        let stage = &start["stage_vocoder"];
        assert_eq!(stage["voices"]["cyberpunk"].as_array().map(Vec::len), Some(6));
        assert_eq!(stage["label"], "chrome choir");
        assert_eq!(stage["label_source"], "saved");
        assert_eq!(stage["running"], false);
        assert_eq!(stage["monitor"], json!({
            "state": "stopped", "requested": null, "target": null, "active": null, "problem": null
        }));
        assert!(stage["exact_shortcut"].is_null());
        assert!(stage["preview"].is_null());
        let preview = get(json!({"preview_voice":" Chrome CHOIR "})).await;
        let p = &preview["stage_vocoder"]["preview"];
        assert_eq!(p["name"], "Chrome Choir");
        assert_eq!(p["saved_name_collision"], "chrome choir");
        assert_eq!(p["menu"], "Cyberpunk");
        assert_eq!(p["changes"]["size"], json!({"from":23,"to":-15}));
        assert_eq!(p["changes"]["character"], json!({"from":null,"to":37}));
        assert_eq!(p["target"]["choir"], 44);
        assert_eq!(p["target"]["recording_pct"], Value::Null);
        assert_eq!(p["target"]["blend"], "synth_only");
        assert_eq!(p["target"]["fine_articulation"], true);
        let alias = get(json!({"preview_voice":" LOW "})).await;
        assert_eq!(alias["stage_vocoder"]["preview"]["name"], "Low");
        let unknown = call(&r.server, "get_settings", json!({"preview_voice":"missing"})).await;
        assert_eq!(unknown.is_error, Some(true));
        assert!(text(&unknown).contains("stage_vocoder.voices"));
        assert_eq!(std::fs::read(r.home.path()).unwrap(), file);
        assert_eq!(r.home.running().voice(), kept);
        assert_eq!(r.server.engine().live_patch(), patch);
        assert!(r.server.engine().control_status().lease.is_none());
        assert!(r.hub.vocoded().is_none() && r.hub.call_output().is_none());
        assert!(r._writers.lock().unwrap().is_empty());
        let tools = Ps3300McpServer::tool_definitions();
        let schema = &tools.iter().find(|t| t.name == "get_settings").unwrap().input_schema;
        assert!(json!(schema)["properties"]["preview_voice"]["description"].is_string());
        r.server.engine().shutdown();
    }

    #[tokio::test]
    async fn stage_voice_name_follows_the_controls_even_without_a_call_output() {
        use ps3300_audio::vocoder::{Hear, VoiceBlend, VoiceColor};
        use std::sync::atomic::Ordering;
        let r = rig("voice-changes", None);
        let (mic, mut mw) = HubInput::synthetic("Test Mic", 0, SR);
        let (synth, mut sw) = HubInput::synthetic("Test Synth", 0, SR);
        r.hub.insert(Role::Mic, mic);
        r.hub.insert(Role::Synth, synth);
        mw.push(&[0.; 480]);
        sw.push(&[0.; 480]);
        r.hub.set_call_private(true);
        let on = r.hub.start_vocoder(Hear::plain(r.home.call_devices(), false)).unwrap();
        let blend = r.hub.voice_blend().unwrap();
        blend.set(VoiceBlend::SynthOnly);
        let detail = r.hub.vocoder_detail().unwrap();
        detail.store(true, Ordering::Relaxed);
        let color = VoiceColor { bass_db: 0, treble_db: 2, character: 37 };
        blend.set_color(color);
        let chrome = VoiceMix { size: -15, machine: 28, choir: 44, ..Default::default() };
        let set = |voice| r.home.change(r.server.engine(), "window", |s| s.set_voice(voice)).unwrap();
        let read = || async {
            let v = call(&r.server, "get_settings", json!({"preview_voice":"Chrome Choir"})).await;
            assert_ne!(v.is_error, Some(true), "{}", text(&v));
            serde_json::from_str::<Value>(&text(&v)).unwrap()["stage_vocoder"].clone()
        };
        set(chrome);
        let exact = read().await;
        assert_eq!(exact["exact_shortcut"], "Chrome Choir");
        assert_eq!(exact["preview"]["changes"], json!({}));
        assert_eq!(exact["label_source"], "shortcut");
        set(VoiceMix { choir: 53, ..chrome });
        let edit = read().await;
        assert!(edit["exact_shortcut"].is_null());
        assert_eq!(edit["label"], "Your own");
        assert_eq!(edit["preview"]["changes"], json!({"choir":{"from":53,"to":44}}));
        set(VoiceMix { voice_spread: true, ..chrome });
        let wider = read().await;
        assert_eq!(wider["label"], "Chrome Choir");
        assert!(wider["exact_shortcut"].is_null());
        assert_eq!(wider["preview"]["changes"], json!({"voice_spread":{"from":true,"to":false}}));
        set(VoiceMix { like: Some(Like { tone: Tone([-2;48]), pct: 0 }), ..chrome });
        let recording = read().await;
        assert_eq!(recording["preview"]["changes"], json!({"recording_pct":{"from":0,"to":null}}));
        assert!(recording["exact_shortcut"].is_null());
        set(chrome);
        blend.set_color(VoiceColor { bass_db: 1, ..color });
        let warmer = read().await;
        assert!(warmer["exact_shortcut"].is_null());
        assert_eq!(warmer["preview"]["changes"], json!({"bass_db":{"from":1,"to":0}}));
        blend.set_color(color);
        detail.store(false, Ordering::Relaxed);
        assert!(read().await["exact_shortcut"].is_null());
        detail.store(true, Ordering::Relaxed);
        blend.set(VoiceBlend::Speech);
        let spoken = read().await;
        assert!(spoken["exact_shortcut"].is_null());
        assert_eq!(spoken["controls"]["blend"], "speech");
        assert_eq!(blend.get(), VoiceBlend::Speech);
        assert_eq!(blend.color(), color);
        assert!(r.hub.call_private() && r.hub.call_output().is_none());
        assert!(r.server.engine().control_status().lease.is_none());
        drop(on);
        let stopped = read().await;
        assert_eq!(stopped["running"], false);
        assert!(stopped["exact_shortcut"].is_null());
        assert!(stopped["controls"]["blend"].is_null());
        r.server.engine().shutdown();
    }

    /// Each description fits the 600 characters a client shows, and the saved assistant port's
    /// default is the port the server serves on without one.
    #[test]
    fn the_descriptions_fit_and_the_port_default_is_the_server_s() {
        for d in [GET_SETTINGS, SET_SETTINGS, LIST_AUDIO_INPUTS] {
            assert!(d.len() <= 600, "{} characters: {d}", d.len());
        }
        assert_eq!(settings::DEFAULT_MCP_PORT, crate::http::DEFAULT_PORT);
        assert_eq!(Settings::default().mcp_port, crate::http::DEFAULT_PORT);
    }
}
