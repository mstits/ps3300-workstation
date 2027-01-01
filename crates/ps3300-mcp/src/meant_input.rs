//! Which audio input a call reads, and the permission to read it.
//!
//! A call that names none means the Synth input the person has open, on its own channel. None is
//! opened in its place and no other channel of its interface is read: either can be the microphone.
//! A device the call names is read under Allow recording unless the hub has it open as the synth's
//! own, since an input still to be opened can be a microphone whatever it is called.

use std::sync::Arc;

use ps3300_audio::consent::{Recording, Source};
use ps3300_audio::{AudioHub, HubInput, Role};

use crate::server::Ps3300McpServer;

/// Why a call that names no input is refused while the person has no Synth input open.
const NONE_OPEN: &str = "no Synth audio input is open, and none is opened without a name, since it could be the microphone. The \
    person chooses it in the window's Settings, or name input_device (list_audio_inputs). Nothing was played.";

/// Why a run or a take on the person's own input ends with it.
pub(crate) const INPUT_GONE: &str = "the Synth audio input was turned off or changed";

/// An input that a call reads.
pub(crate) struct Reading {
    pub input: Arc<HubInput>,
    /// Opened for this call alone, which closes it.
    pub private: bool,
    pub permit: Recording,
}

impl Ps3300McpServer {
    /// The device and 0-based channel to look an input up by (`AudioHub::find`), from a call's
    /// input_device and its 1-based input_channel. No device, or a blank one, is the open Synth
    /// input. A device named with no channel is read where the synth is on it, else on its first.
    pub(crate) fn meant_input(&self, device: Option<&str>, channel: Option<u16>) -> Result<(Option<String>, u16), String> {
        let asked = match channel {
            Some(0) => return Err("input_channel is 1-based".into()),
            c => c.map(|c| c - 1),
        };
        let hub = self.hub();
        let synth = hub.input(Role::Synth).filter(|i| i.is_open());
        if let Some(name) = device.map(str::trim).filter(|name| !name.is_empty()) {
            let of_the_synth = synth.map(|i| i.channel).filter(|&c| hub.find(Some(name), c).is_some_and(|i| is_the_synths(hub, &i)));
            return Ok((Some(name.to_string()), asked.or(of_the_synth).unwrap_or(0)));
        }
        let refused = |why: String| {
            tracing::warn!("a take or a drone was refused: {why}");
            Err(why)
        };
        match synth {
            None => refused(NONE_OPEN.into()),
            Some(i) if asked.is_some_and(|c| c != i.channel) => refused(format!(
                "input_channel {} is not the Synth audio input, which is channel {} of {}. Leave it out, or name input_device with it. \
                 Nothing was played.",
                asked.unwrap_or_default() + 1,
                i.channel + 1,
                i.device
            )),
            Some(i) => Ok((None, i.channel)),
        }
    }
}

fn is_the_synths(hub: &AudioHub, input: &Arc<HubInput>) -> bool {
    hub.input(Role::Synth).is_some_and(|i| Arc::ptr_eq(&i, input))
}

/// The permission an agent needs to read `input`, which the hub has open, for `action`.
fn permit_for(hub: &AudioHub, input: &Arc<HubInput>, action: &'static str) -> Result<Recording, String> {
    let role = if is_the_synths(hub, input) { Role::Synth } else { Role::Mic };
    Recording::agent_input(hub, role, input, action)
}

/// Whether an agent may read the device it names for `action`, asked before a job is started for it.
pub(crate) fn may_read(hub: &AudioHub, device: &str, channel: u16, action: &'static str) -> Result<(), String> {
    match hub.find(Some(device), channel) {
        Some(input) => permit_for(hub, &input, action),
        None => Recording::agent(hub, Source::Microphone, action),
    }
    .map(|_| ())
}

/// The input that `device` and `channel` stand for ([`Ps3300McpServer::meant_input`]), with the
/// permission to read it for `action`. One the hub does not have open is opened when the call named
/// it, and only then. Opening a device can take seconds, so this runs off the runtime.
pub(crate) fn reading(hub: &AudioHub, device: Option<&str>, channel: u16, action: &'static str) -> Result<Reading, String> {
    // The handle that is judged is the one that is read. Looked up again by its name, it could be a
    // microphone by then.
    if let Some(input) = hub.find(device, channel) {
        let permit = permit_for(hub, &input, action)?;
        return Ok(Reading { input, private: false, permit });
    }
    let Some(device) = device else {
        tracing::warn!("{action} refused: {INPUT_GONE}");
        return Err(INPUT_GONE.into());
    };
    let permit = Recording::agent(hub, Source::Microphone, action)?;
    let (input, private) = own::open(hub, device, channel)?;
    Ok(Reading { input, private, permit })
}

#[cfg(test)]
pub(crate) use own::offer;

/// Opens the device a call names. A module of its own so its test half sits indented: the source
/// scans in the tests cut a file at its first unindented test attribute.
mod own {
    use super::{Arc, AudioHub, HubInput};

    /// The device, and whether it is this call's own to close.
    #[cfg(not(test))]
    pub(super) fn open(hub: &AudioHub, device: &str, channel: u16) -> Result<(Arc<HubInput>, bool), String> {
        hub.found_or_opened(Some(device), channel, HubInput::open)
    }

    /// What the tests put in place of devices.
    #[cfg(test)]
    static OFFERED: std::sync::Mutex<Vec<Arc<HubInput>>> = std::sync::Mutex::new(Vec::new());

    /// Have a call that names `input`'s device open it for itself, outside its hub.
    #[cfg(test)]
    pub(crate) fn offer(input: Arc<HubInput>) {
        crate::poison::lock(&OFFERED, "offered inputs").push(input);
    }

    /// The input a test offered under that name. No test opens an audio device.
    #[cfg(test)]
    pub(super) fn open(_: &AudioHub, device: &str, channel: u16) -> Result<(Arc<HubInput>, bool), String> {
        let offered = crate::poison::lock(&OFFERED, "offered inputs");
        let input = offered.iter().find(|i| i.device == device && i.channel == channel);
        input.map(|i| (i.clone(), true)).ok_or_else(|| format!("a test opens no audio device ({device}, channel {})", channel + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};

    const SR: u32 = 8000;

    fn server(tag: &str) -> Ps3300McpServer {
        let dir = ps3300_core::test_dir::fresh(&format!("meant-input-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), Arc::new(AudioHub::new()))
    }

    fn put(s: &Ps3300McpServer, role: Role, device: &str, channel: u16) {
        s.hub().insert(role, HubInput::synthetic(device, channel, SR).0);
    }

    /// With no name a call means the open Synth input on its own channel, and is refused when there
    /// is none or when it asks for another channel: it is never sent to a device nobody chose. A
    /// blank name is no name. Seen failing with channel 1 taken for a channel nobody gave and no look
    /// at what is open, as it was.
    #[test]
    fn a_call_that_names_no_input_means_the_open_synth_input() {
        let s = server("none");
        for blank in [None, Some(""), Some(" ")] {
            for channel in [None, Some(1)] {
                let why = s.meant_input(blank, channel).unwrap_err();
                assert!(why.contains("no Synth audio input is open") && why.ends_with("Nothing was played."), "{why}");
            }
        }
        put(&s, Role::Mic, "microAUDIO 722", 0);
        assert!(s.meant_input(None, None).is_err(), "the microphone is not the synth's input");
        put(&s, Role::Synth, "microAUDIO 722", 1);
        for blank in [None, Some(""), Some(" ")] {
            assert_eq!(s.meant_input(blank, None), Ok((None, 1)));
            assert_eq!(s.meant_input(blank, Some(2)), Ok((None, 1)), "its own channel may be said");
            let why = s.meant_input(blank, Some(1)).unwrap_err();
            assert!(why.contains("input_channel 1 is not the Synth audio input, which is channel 2 of microAUDIO 722"), "{why}");
        }
        assert_eq!(s.meant_input(None, Some(0)).unwrap_err(), "input_channel is 1-based");
    }

    /// A named device is that device, on the channel given. With none given it is the synth's when
    /// the synth is on that device, since its first can be the microphone's, else the first. Seen
    /// failing with channel 1 taken for every device named without one.
    #[test]
    fn a_device_named_without_a_channel_is_read_where_the_synth_is_on_it() {
        let s = server("named");
        let named = |device: &str, channel| s.meant_input(Some(device), channel).unwrap();
        assert_eq!(named("microAUDIO", None), (Some("microAUDIO".into()), 0), "nothing is open to go by");
        put(&s, Role::Synth, "microAUDIO 722", 1);
        put(&s, Role::Mic, "USB Mic", 1);
        assert_eq!(named(" microaudio ", None), (Some("microaudio".into()), 1));
        assert_eq!(named("microAUDIO", Some(1)), (Some("microAUDIO".into()), 0));
        assert_eq!(named("USB Mic", None), (Some("USB Mic".into()), 0), "the synth is not on that one");
        assert_eq!(named("Scarlett", Some(3)), (Some("Scarlett".into()), 2));
    }

    /// What a caller reads of input_channel says both defaults: the synth's channel, and the first of
    /// another device. Seen failing with the synth's alone named, as it was.
    #[test]
    fn every_input_channel_says_where_another_device_is_read() {
        fn said(v: &serde_json::Value, found: &mut Vec<String>) {
            if let Some(d) = v.pointer("/properties/input_channel/description") {
                found.push(d.as_str().unwrap().to_owned());
            }
            let inner: Vec<_> = v.as_object().map(|o| o.values().collect()).or(v.as_array().map(|a| a.iter().collect())).unwrap_or_default();
            inner.into_iter().for_each(|v| said(v, found));
        }
        let mut found = Vec::new();
        Ps3300McpServer::tool_definitions().iter().for_each(|t| said(&serde_json::json!(t.input_schema), &mut found));
        let page = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tools/measuring.md");
        let page = std::fs::read_to_string(page).unwrap();
        found.extend(page.lines().filter(|l| l.starts_with("| `input_channel` |")).map(str::to_owned));
        assert!(found.len() > 7, "{found:#?}");
        let wrong: Vec<_> = found.iter().filter(|d| !d.contains("the synth's, or 1 on another device")).collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// Nothing is opened for a call that named nothing, with Allow recording on too: its input was
    /// turned off since it was asked for. A named one needs that permission before it is opened,
    /// the Synth input does not, and a microphone the hub has open does. Seen failing with the
    /// opener asked for an unnamed input, and with a named one opened before the permission.
    #[test]
    fn only_a_named_input_is_opened_and_only_when_allowed() {
        let s = server("open");
        let hub = s.hub();
        let read = |device, channel| reading(hub, device, channel, "a test").map(|r| (r.input.device.clone(), r.private, r.permit.source));
        let refused = |device, channel| read(device, channel).unwrap_err();
        offer(HubInput::synthetic("named for the open test", 0, SR).0);
        let named = Some("named for the open test");
        assert!(refused(named, 0).contains("needs microphone permission"));
        assert!(may_read(hub, "named for the open test", 0, "a test").is_err());
        assert_eq!(refused(None, 0), INPUT_GONE);
        hub.agent_record_mic.set_from_window(true);
        assert_eq!(refused(None, 0), INPUT_GONE);
        assert_eq!(read(named, 0), Ok(("named for the open test".into(), true, Source::Microphone)));
        assert!(may_read(hub, "named for the open test", 0, "a test").is_ok());
        hub.agent_record_mic.set_from_window(false);
        put(&s, Role::Synth, "microAUDIO 722", 1);
        put(&s, Role::Mic, "microAUDIO 722", 0);
        for device in [None, Some("microaudio")] {
            assert_eq!(read(device, 1), Ok(("microAUDIO 722".into(), false, Source::Synth)));
        }
        assert!(refused(Some("microaudio"), 0).contains("needs microphone permission"), "the microphone's channel of the synth's interface");
        assert_eq!(refused(None, 0), INPUT_GONE);
    }
}
