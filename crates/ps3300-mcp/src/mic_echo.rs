//! Echo cancelling for a voice mode: the saved setting (`settings::EchoCancel`) run on the mic a
//! policy reads, against the hub's synth input (`ps3300_audio::echo`).
//!
//! It is the run's own and ends with it. While it runs it looks again four times a second
//! (`follow`), so a change in the window or by set_settings is heard at once, a synth input opened
//! late is used, and one that was swapped or closed is let go. With no synth input open the mic is
//! read as it is. A replayed take is never cleaned: the synth playing now is not in it.

use std::sync::Arc;

use ps3300_audio::echo::{CleanMic, Remove, Tuning};
use ps3300_audio::{AudioHub, HubInput};
use ps3300_core::settings::{EchoCancel, EchoLearning};
use ps3300_midi::{EchoStatus, Engine};

/// The canceller's terms for a setting.
pub fn tuning(set: &EchoCancel) -> Tuning {
    let (amount, longest_ms, learning) = set.runs();
    Tuning {
        remove: amount.map_or(Remove::WhenHeard, |pct| Remove::Share(f32::from(pct.min(100)) / 100.0)),
        span_s: f32::from(longest_ms) / 1000.0,
        // On the held "ee" of 2026-12-17, 0.99999 read 45% right and 0.99 47%, against 72 to 75%
        // for these three.
        keep: match learning {
            EchoLearning::Slow => 0.9999,
            EchoLearning::Normal => 0.9995,
            EchoLearning::Fast => 0.999,
        },
    }
}

/// The mic of one run, with the synth taken out as the setting says.
#[derive(Default)]
pub struct MicEcho {
    set: EchoCancel,
    clean: Option<CleanMic>,
}

impl MicEcho {
    /// Take up the setting and the synth input as they are now.
    pub fn follow(&mut self, engine: &Arc<Engine>, hub: &AudioHub, mic: &Arc<HubInput>) {
        let set = crate::settings_tools::home_of(engine).map(|h| h.running().echo_cancel).unwrap_or_default();
        // With the loop on it: the room plays the two together, and both reach the mic.
        let Some(synth) = hub.synth_and_loop().filter(|s| s.is_live()) else {
            if self.clean.take().is_some() {
                tracing::warn!("echo cancelling stopped: the synth input stopped, so the mic is read as it is");
            }
            self.set = set;
            return;
        };
        if self.clean.as_ref().is_none_or(|c| !c.reads(&synth)) {
            self.clean = CleanMic::new(mic, &synth, tuning(&set));
            if self.clean.is_some() {
                tracing::info!(mic = %mic.device, synth = %synth.device, preset = ?set.preset, "echo cancelling follows the synth input");
            }
        } else if set != self.set
            && let Some(c) = &mut self.clean
        {
            c.tune(tuning(&set));
            tracing::info!(?set, "echo cancelling changed");
        }
        self.set = set;
    }

    /// Take the synth out of `buf`, the mic's newest samples up to index `to`. It is left as it is
    /// while there is nothing to take out of it.
    pub fn clean(&mut self, to: u64, buf: &mut [f32]) {
        if let Some(c) = &mut self.clean {
            c.window(to, buf);
        }
    }

    pub fn status(&self) -> Option<EchoStatus> {
        let c = self.clean.as_ref()?;
        let leak = c.leak()?;
        Some(EchoStatus { against_voice_db: (leak.over_rest_db() * 10.0).round() / 10.0, removing_pct: (c.share() * 100.0).round() as u8 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_audio::Role;
    use ps3300_core::settings::{self, EchoPreset, Flags};
    use ps3300_midi::{EngineConfig, FakeSynth};

    use crate::settings_tools::{Reach, SettingsHome, attach};

    /// A change of the setting reaches a running mode at its next look, a synth input opened late
    /// is taken up, and one that closes is let go. Seen failing with `follow` keeping the setting
    /// it started with: Headphones left the synth being taken out.
    #[test]
    fn a_run_follows_the_setting_and_the_synth_input() {
        let dir = std::env::temp_dir().join(format!("ps3300-mic-echo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let presets = dir.clone();
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(|_: Option<&str>, _| Err("no inputs here".into())),
            list: Arc::new(Vec::new),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.join(settings::FILE_NAME), &Flags::default(), reach);
        attach(&engine, home.clone());
        let set = |e: EchoCancel| home.change(&engine, "a test", |s| s.echo_cancel = e).unwrap();

        let (mic, mut mic_w) = HubInput::synthetic("Mic", 0, 48_000);
        mic_w.push(&[0.0; 480]);
        let mut echo = MicEcho::default();
        echo.follow(&engine, &hub, &mic);
        assert!(echo.clean.is_none(), "no synth input yet");

        let (synth, mut synth_w) = HubInput::synthetic("Synth", 0, 48_000);
        synth_w.push(&[0.0; 480]);
        hub.insert(Role::Synth, synth.clone());
        set(EchoCancel { preset: EchoPreset::DeskSpeakers, ..EchoCancel::default() });
        echo.follow(&engine, &hub, &mic);
        assert_eq!(echo.clean.as_ref().map(CleanMic::share), Some(1.0));
        set(EchoCancel { preset: EchoPreset::Headphones, ..EchoCancel::default() });
        echo.follow(&engine, &hub, &mic);
        assert_eq!(echo.clean.as_ref().map(CleanMic::share), Some(0.0));
        set(EchoCancel { preset: EchoPreset::Custom, amount_pct: 40, longest_ms: 300, ..EchoCancel::default() });
        echo.follow(&engine, &hub, &mic);
        assert_eq!(echo.clean.as_ref().map(CleanMic::share), Some(0.4));

        synth.close();
        echo.follow(&engine, &hub, &mic);
        assert!(echo.clean.is_none(), "a closed synth input is let go");
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
