//! Process-local consent. No permission is loaded from settings or set by a client.
//! A new approval never revives an old recording.
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::hub::{AudioHub, HubInput, Role};

#[derive(Default)]
pub struct Permission(Mutex<Option<Arc<AtomicBool>>>);

impl Permission {
    pub fn allowed(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub fn set_from_window(&self, on: bool) {
        let mut current = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            current.get_or_insert_with(|| Arc::new(AtomicBool::new(true)));
        } else if let Some(old) = current.take() {
            old.store(false, Ordering::Release);
        }
    }

    /// Capture the grant before file inspection determines whether it is needed.
    pub fn current(&self) -> Option<Grant> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone().map(Grant)
    }

    pub fn require(&self, action: &'static str) -> Result<Grant, String> {
        self.current().ok_or_else(|| {
            let why = format!("{action} needs microphone permission in Settings under Files and assistants");
            tracing::warn!("{why}");
            why
        })
    }
}

#[derive(Clone)]
pub struct Grant(Arc<AtomicBool>);

impl Grant {
    pub fn check(&self) -> Result<(), String> {
        if self.0.load(Ordering::Acquire) {
            Ok(())
        } else {
            tracing::warn!("microphone permission withdrawn");
            Err("microphone permission withdrawn".into())
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Synth,
    Microphone,
    Replay,
    Unclassified,
}

impl Source {
    pub fn private(self) -> bool {
        matches!(self, Self::Microphone | Self::Unclassified)
    }

    /// Check the captured handle, including a second name for the same channel.
    pub fn input(hub: &AudioHub, role: Role, input: &HubInput) -> Self {
        if input.is_replay() {
            return Self::Replay;
        }
        if role == Role::Mic || hub.microphone_source(input) {
            return Self::Microphone;
        }
        Self::Synth
    }
}

#[derive(Clone)]
pub struct Recording {
    pub source: Source,
    grant: Option<Grant>,
    /// A public stream can acquire private samples during a take.
    became_private: Option<Arc<AtomicBool>>,
}

impl Recording {
    pub fn local(source: Source) -> Self {
        Self { source, grant: None, became_private: None }
    }

    pub fn agent(hub: &AudioHub, source: Source, action: &'static str) -> Result<Self, String> {
        let grant = source.private().then(|| hub.agent_record_mic.require(action)).transpose()?;
        Ok(Self { source, grant, became_private: None })
    }

    /// Bind permission to the original input without retaining a device.
    pub fn agent_input(hub: &AudioHub, role: Role, input: &HubInput, action: &'static str) -> Result<Self, String> {
        let mut recording = Self::agent(hub, Source::input(hub, role, input), action)?;
        if !recording.source.private() {
            recording.became_private = Some(input.was_mic.clone());
        }
        Ok(recording)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.became_private.as_ref().is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err("The input started carrying microphone audio. Review permission and record again".into());
        }
        self.grant.as_ref().map_or(Ok(()), Grant::check)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_preserves_microphone_alias_on_a_new_synth_handle_and_its_rewind() {
        let hub = AudioHub::new();
        let input = |ch| HubInput::synthetic("interface", ch, 8_000).0;
        hub.insert(Role::Mic, input(0));
        let (file, _w) = HubInput::replay_voice("clip", 8_000);
        let original = hub.try_swap_replay_mic(file.clone()).unwrap();
        let classify = |i: &HubInput| Source::input(&hub, Role::Synth, i);
        assert_eq!(classify(&file), Source::Replay);
        assert_eq!(classify(&input(1)), Source::Synth);
        let alias = input(0);
        assert_eq!(classify(&alias), Source::Microphone);
        hub.insert(Role::Synth, alias.clone());
        hub.insert(Role::Mic, input(2));
        assert!(!hub.restore_replay_mic(&file, original));
        assert_eq!(classify(&alias), Source::Microphone, "rewind retains the old channel");
        let fresh = input(0);
        hub.insert(Role::Synth, fresh.clone());
        assert_eq!(classify(&fresh), Source::Synth);
    }

    #[test]
    fn replay_preserves_microphone_alias_for_an_already_started_capture() {
        let hub = AudioHub::new();
        let input = HubInput::synthetic("interface", 0, 8_000).0;
        hub.insert(Role::Synth, input.clone());
        let take = Recording::agent_input(&hub, Role::Synth, &input, "capture").unwrap();
        assert!(take.check().is_ok());
        hub.insert(Role::Mic, HubInput::synthetic("interface", 0, 8_000).0);
        hub.agent_record_mic.set_from_window(true);
        assert!(take.check().is_err());
    }

    #[test]
    fn a_detached_recording_still_follows_its_physical_channel() {
        let hub = AudioHub::new();
        let input = |ch| HubInput::synthetic("interface", ch, 8_000).0;
        let original = input(0);
        let other = input(1);
        hub.insert(Role::Synth, original.clone());
        let first = Recording::agent_input(&hub, Role::Synth, &original, "first").unwrap();
        hub.insert(Role::Synth, other.clone());
        let second = Recording::agent_input(&hub, Role::Synth, &other, "second").unwrap();
        hub.insert(Role::Mic, input(2));
        assert!(first.check().is_ok() && second.check().is_ok());
        hub.insert(Role::Mic, input(0));
        hub.insert(Role::Mic, input(2));
        assert!(first.check().is_err());
        assert!(original.was_microphone());
        assert!(second.check().is_ok());
        let fresh = input(0);
        hub.insert(Role::Synth, fresh.clone());
        assert!(!fresh.was_microphone());
    }

    #[test]
    fn current_grant_cannot_be_revived_by_reapproval() {
        let permission = Permission::default();
        assert!(permission.current().is_none());
        permission.set_from_window(true);
        let original = permission.current().unwrap();
        assert!(original.check().is_ok());
        permission.set_from_window(false);
        assert!(permission.current().is_none());
        permission.set_from_window(true);
        assert!(original.check().is_err());
        assert!(permission.current().unwrap().check().is_ok());
    }

    #[test]
    fn old_capture_does_not_resume_with_a_new_permission() {
        let hub = AudioHub::new();
        assert!(!hub.agent_record_mic.allowed() && !hub.agent_read_mic.allowed());
        hub.agent_record_mic.set_from_window(true);
        let old = Recording::agent(&hub, Source::Microphone, "test").unwrap();
        assert!(old.check().is_ok() && !hub.agent_read_mic.allowed());
        hub.agent_record_mic.set_from_window(false);
        hub.agent_record_mic.set_from_window(true);
        assert!(old.check().is_err());
        assert!(Recording::agent(&hub, Source::Microphone, "test").is_ok());
    }
}
