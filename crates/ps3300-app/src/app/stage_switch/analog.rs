//! One-run Voice variations. Each recipe also works as a custom replay_voice policy.
//! Start from the same Stage switch as a manual selection, including its stop and restore.
use super::{Role, StageMode, StageSwitch, policy};
use policy::{Policy, PolicyInput, PolicyMap, PolicySpec};
use ps3300_core::performance::OffCall;
use ps3300_mcp::performance_tools::synth_unheard;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Articulation {
    #[default]
    Original,
    Harmonics,
    Shared,
    BrightAir,
    QuickSpeech,
    StrongerSpeech,
    SharedOctave,
    Independent,
}

impl Articulation {
    pub(in crate::app) fn title(self) -> &'static str {
        match self {
            Self::Original => "Follow pitch",
            Self::Harmonics => "Harmonics",
            Self::Shared => "Shared voice",
            Self::BrightAir => "Bright air",
            Self::QuickSpeech => "Quick speech",
            Self::StrongerSpeech => "Stronger speech",
            Self::SharedOctave => "CENTER +1 octave",
            Self::Independent => "Independent vowel",
        }
    }

    pub(in crate::app) fn is_shared(self) -> bool {
        matches!(self, Self::Shared | Self::BrightAir | Self::QuickSpeech | Self::StrongerSpeech | Self::SharedOctave)
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Tuning {
    #[default]
    Keep,
    Unison,
    Spread,
}

#[derive(Clone, Copy)]
pub(super) struct Analog {
    route: u64,
    tuning: Tuning,
    articulation: Articulation,
}

impl Analog {
    pub(super) fn policy(self, sensitivity_db: f32) -> Result<Policy, String> {
        let recipe = match self.articulation {
            Articulation::Original => include_str!("analog_speech.json"),
            Articulation::Harmonics => include_str!("harmonics.json"),
            Articulation::Shared | Articulation::BrightAir | Articulation::QuickSpeech
                | Articulation::StrongerSpeech | Articulation::SharedOctave => include_str!("shared_voice.json"),
            Articulation::Independent => include_str!("independent_vowel.json"),
        };
        let mut spec: PolicySpec = serde_json::from_str(recipe).map_err(|e| e.to_string())?;
        let quick = matches!(self.articulation, Articulation::QuickSpeech | Articulation::StrongerSpeech);
        if quick || self.articulation == Articulation::BrightAir {
            spec.name = self.articulation.title().into();
            spec.description = Some("LEFT follows pitch and lower vowels. CENTER follows the strongest upper voice tone. RIGHT tracks high-band brightness using measured resonator curves.".into());
            // The recordings of the synth behind these values are in docs/performance-research.md.
            // Release a stale octave between syllables. Leave sung modes alone.
            let scales = if quick {
                let sung = spec.sung_notes.as_mut().ok_or("Quick speech needs a pitch tracker.")?;
                sung.onset_ms = Some(15.);
                sung.release_ms = Some(75.);
                [1.29, 1.2, 1.11]
            } else {
                [1.075, 1., 0.925]
            };
            for (field, scale) in ["reso_1", "reso_2", "reso_3"].into_iter().zip(scales) {
                let rule = spec.rules.iter_mut().find(|r| {
                    r.input == PolicyInput::VoiceHfCentroidHz && r.target.panels.as_deref() == Some(&[3]) && r.target.field == field
                }).ok_or_else(|| format!("{} needs RIGHT {field}.", self.articulation.title()))?;
                rule.map = PolicyMap::Follow { scale: Some(scale) };
                if quick {
                    rule.hysteresis_steps = Some(2.);
                }
            }
        }
        if self.articulation == Articulation::StrongerSpeech {
            stronger_speech(&mut spec)?;
        }
        if self.articulation == Articulation::SharedOctave {
            spec.name = "Shared voice · CENTER up an octave".into();
            let setup = spec.setup.as_mut().ok_or("Shared voice needs a panel setup.")?;
            setup.panel_mut(1).scale = Some(ps3300_core::codec::OctaveFootage::Ft4);
        }
        spec.panel_detune_cents = match self.tuning {
            Tuning::Keep => None,
            Tuning::Unison => Some([0.; 3]),
            Tuning::Spread => Some([-2.5, 2.5, 0.]),
        };
        let shift = sensitivity_db - policy::STAGE_SENSITIVITY_DB;
        if let Some(gate) = &mut spec.voice_gate_dbfs {
            *gate -= shift;
        }
        if let Some(sung) = &mut spec.sung_notes {
            sung.on_level_dbfs -= shift;
        }
        // Move the CENTER or RIGHT note switch with the voice gate.
        for switch in &mut spec.switches {
            if switch.input == PolicyInput::VoiceLevelDbfs {
                switch.on_at -= shift;
                switch.off_at -= shift;
            }
        }
        for rule in &mut spec.rules {
            if rule.input == PolicyInput::VoiceBandOwnDb && let PolicyMap::Linear { from, .. } = &mut rule.map {
                *from = from.map(|x| x - shift);
            }
            if let Some(duck) = &mut rule.duck {
                duck.from = duck.from.map(|x| x - shift);
            }
        }
        Policy::new(spec)
    }
}

/// Measured Quick speech variant. Keep the mixer shut at rest and play
/// RIGHT's five keys only while the articulation switch is open.
fn stronger_speech(spec: &mut PolicySpec) -> Result<(), String> {
    for (panel, top) in [(1, 60), (2, 42), (3, 27)] {
        let level = spec.rules.iter_mut().find(|r| {
            r.input == PolicyInput::VoiceBandOwnDb && r.target.panels.as_deref() == Some(&[panel]) && r.target.field == "ch_volume"
        }).ok_or_else(|| format!("Stronger speech needs a volume rule for panel {panel}."))?;
        let PolicyMap::Linear { to, .. } = &mut level.map else {
            return Err("Stronger speech needs linear volume rules.".into());
        };
        to[1] = ps3300_core::codec::cc_to_unit(top);
        if panel == 3 {
            level.duck = Some(policy::PolicyDuck {
                input: PolicyInput::VoiceLevelDbfs, from: [-33., -20.], attack_ms: Some(2.), release_ms: Some(10.),
            });
        }
    }
    let notes = spec.held_notes.take().filter(|n| n.panel == 3).ok_or("Stronger speech needs the RIGHT keys.")?;
    spec.switches.push(policy::PolicySwitch {
        id: "articulation".into(), input: PolicyInput::VoiceLevelDbfs, smoothing_ms: Some(0.),
        on_at: -74., off_at: -90., hold_ms: Some(0.), quiet_ms: Some(35.), release_ms: None, patch: Default::default(), notes: Some(notes),
    });
    Ok(())
}

impl StageSwitch {
    pub fn articulation(&self) -> Option<Articulation> {
        self.analog.filter(|_| self.mode == StageMode::Voice).map(|a| a.articulation)
    }

    pub fn analog_selected(&self) -> bool {
        self.articulation().is_some()
    }

    /// Check again at admission. Do not carry a request to another connection.
    pub(super) fn analog_route(&self, tuning: Tuning) -> Result<u64, &'static str> {
        let server = self.server.as_ref().ok_or("Open the workstation with MIDI enabled.")?;
        let engine = server.engine();
        let route = engine.route_generation();
        let status = engine.status();
        if !status.on_hardware() {
            return Err("Connect the PS-3300 first.");
        }
        if !status.mode_detected || !status.layout.multi_channel {
            return Err("Check the PS-3300 Multi-channel MIDI setting.");
        }
        OffCall::AnalogSpeech.may_start(server.hub().call_private())?;
        if !engine.read(|s| s.limiter.speaker_saver) {
            return Err("Turn on Speaker saver at the top of the window.");
        }
        if !server.hub().input(Role::Mic).is_some_and(|i| i.is_live()) {
            return Err("Open the microphone in Settings.");
        }
        // Match AudioHub::private_instrument before Start closes the input meters.
        if let Some(why) = synth_unheard(server.hub()) {
            return Err(why);
        }
        if tuning != Tuning::Keep && (!engine.pot_law().table() || !engine.has_edit_buffer()) {
            return Err("Choose Keep tuning until the 10-bit tuning table and edit buffer are available.");
        }
        if status.trajectory.is_some() || status.midi_playback.is_some() || status.replay.is_some()
            || !status.held_notes.is_empty() || !status.keyboard_notes_seen.held.is_empty()
            || engine.control_status().lease.is_some() || engine.policy_status().is_some()
        {
            return Err("Stop playback and release the keys first.");
        }
        Ok(route)
    }

    pub fn analog_ready(&self, tuning: Tuning) -> Result<u64, &'static str> {
        if self.mode != StageMode::Off || self.run.is_some() {
            return Err("Choose PATCH on Stage and wait for the run to stop.");
        }
        self.analog_route(tuning)
    }

    pub fn prepare_analog(&mut self, tuning: Tuning, articulation: Articulation) -> Result<(), &'static str> {
        self.analog = Some(Analog { tuning, articulation, route: self.analog_ready(tuning)? });
        Ok(())
    }

    pub(super) fn check_analog(&self) -> Result<(), &'static str> {
        if let Some(a) = self.analog && self.analog_route(a.tuning)? != a.route {
            return Err("The MIDI connection changed. Start analog speech again.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bright_air_on_stage_matches_the_measured_replay_recipe() {
        // The measurement file stays usable on its own as a replay_voice policy.
        let mut measured: PolicySpec = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../../scripts/measure/probes/bright-air.json"
        ))).unwrap();
        measured.name = "Bright air".into();
        let air = Analog { tuning: Tuning::Keep, route: 0, articulation: Articulation::BrightAir };
        let staged = air.policy(policy::STAGE_SENSITIVITY_DB).unwrap();
        assert_eq!(staged.spec().name, measured.name);
        assert_eq!(staged.spec(), &measured);
    }

    #[test]
    fn quick_speech_on_stage_matches_the_measured_replay_recipe() {
        let measured: PolicySpec = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../../scripts/measure/probes/quick-speech.json"
        ))).unwrap();
        let quick = Analog { tuning: Tuning::Keep, route: 0, articulation: Articulation::QuickSpeech };
        assert_eq!(quick.policy(policy::STAGE_SENSITIVITY_DB).unwrap().spec(), &measured);
    }

    #[test]
    fn stronger_speech_matches_the_measured_recipe_and_keeps_its_caps_at_every_sensitivity() {
        let measured: PolicySpec = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../../scripts/measure/probes/stronger-speech.json"
        ))).unwrap();
        let strong = Analog { tuning: Tuning::Keep, route: 0, articulation: Articulation::StrongerSpeech };
        assert_eq!(strong.policy(policy::STAGE_SENSITIVITY_DB).unwrap().spec(), &measured);
        let quick = Analog { articulation: Articulation::QuickSpeech, ..strong };
        for db in [-12., 6., 12.] {
            let shift = db - policy::STAGE_SENSITIVITY_DB;
            let base = quick.policy(db).unwrap();
            let p = strong.policy(db).unwrap();
            let s = p.spec();
            assert_eq!(s.setup, base.spec().setup);
            assert_eq!(s.sung_notes, base.spec().sung_notes);
            assert_eq!(s.voice_gate_dbfs, Some(-54. - shift));
            assert!(s.held_notes.is_none() && !s.vocoder && s.key_voice.is_none());
            let switch = &s.switches[0];
            assert_eq!(switch.notes, base.spec().held_notes);
            assert_eq!((switch.smoothing_ms, switch.hold_ms, switch.quiet_ms, switch.release_ms), (Some(0.), Some(0.), Some(35.), None));
            assert_eq!((switch.on_at, switch.off_at), (-74. - shift, -90. - shift));
            assert!(switch.off_at > -100.);
            for (id, cc) in [("p1_level", 60), ("p2_level", 42), ("air", 27)] {
                let r = s.rules.iter().find(|r| r.id == id).unwrap();
                let PolicyMap::Linear { to, .. } = r.map else { panic!("missing {id} level map") };
                assert_eq!(to, [0., ps3300_core::codec::cc_to_unit(cc)]);
                if id == "air" {
                    assert_eq!(r.duck.as_ref().unwrap().from, [-33. - shift, -20. - shift]);
                }
            }
        }
    }

    #[test]
    fn stronger_speech_bridges_short_pauses_and_reopens_right_on_the_first_read() {
        let strong = Analog { tuning: Tuning::Keep, route: 0, articulation: Articulation::StrongerSpeech };
        let live = ps3300_core::hardware::HardwarePatch::default();
        for db in [-12., 6., 12.] {
            let mut runner = policy::Runner::new(strong.policy(db).unwrap());
            let mut hear = |tick: u32, level| {
                let inputs = policy::PolicyInputs { level_dbfs: Some(level), ..Default::default() };
                runner.tick(f64::from(tick) * 0.01, &inputs, &live);
                runner.take_notes()
            };
            for tick in 0..5 {
                assert!(hear(tick, -100.).is_empty());
            }
            let right = |velocity| [84, 86, 89, 91, 94].map(|note| policy::NoteEvent { panel: 2, note, velocity });
            assert_eq!(hear(5, -50.), right(44));
            for tick in 6..106 {
                assert!(hear(tick, if tick % 2 == 0 { -100. } else { -50. }).is_empty(), "chatter at {db} dB, tick {tick}");
            }
            for tick in 106..110 {
                assert!(hear(tick, -100.).is_empty(), "still within 35 ms of quiet at tick {tick}");
            }
            assert_eq!(hear(110, -100.), right(0));
            assert_eq!(hear(111, -50.), right(44), "no lockout after release at {db} dB");
            for tick in 112..116 {
                assert!(hear(tick, -100.).is_empty());
            }
            assert_eq!(hear(116, -100.), right(0));
            assert!(hear(117, -100.).is_empty());
        }
    }

    #[test]
    fn analog_speech_keeps_the_nine_resonators_and_pitch_at_every_sensitivity() {
        for (tuning, cents) in [(Tuning::Keep, None), (Tuning::Unison, Some([0.; 3])), (Tuning::Spread, Some([-2.5, 2.5, 0.]))] {
            for db in [-12., 6., 12.] {
                let p = Analog { tuning, route: 0, articulation: Articulation::Original }.policy(db).unwrap();
                let s = p.spec();
                assert!(!s.vocoder && s.key_voice.is_none());
                assert_eq!(p.panel_detune_cents(), cents);
                assert_eq!(p.plan()["outputs"], 14);
                assert_eq!(s.voice_gate_dbfs, Some(-54. - (db - 6.)));
                assert_eq!(s.held_notes.as_ref().unwrap().panel, 3);
                assert_eq!(s.sung_notes.as_ref().unwrap().voices.iter().map(|v| v.panel).collect::<Vec<_>>(), [1, 2]);
                let split = Analog { tuning, route: 0, articulation: Articulation::Independent }.policy(db).unwrap();
                assert_eq!(split.panel_detune_cents(), cents);
                let spec = split.spec();
                assert!(!spec.vocoder && spec.key_voice.is_none() && spec.mirror_keys.is_none());
                assert_eq!(spec.switches[0].notes.as_ref().unwrap().panel, 2);
                assert_eq!(Some(spec.switches[0].on_at), spec.voice_gate_dbfs);
                assert_eq!(spec.switches[0].off_at, -60. - (db - 6.));
                assert_eq!(spec.sung_notes.as_ref().unwrap().voices.iter().map(|v| v.panel).collect::<Vec<_>>(), [1]);
                assert_eq!(spec.held_notes.as_ref().unwrap().panel, 3);
                let linked = Analog { tuning, route: 0, articulation: Articulation::Harmonics }.policy(db).unwrap();
                assert_eq!(linked.panel_detune_cents(), cents);
                let h = linked.spec();
                assert!(!h.vocoder && h.key_voice.is_none() && h.switches.is_empty());
                assert_eq!(h.voice_gate_dbfs, s.voice_gate_dbfs);
                assert_eq!(h.sung_notes.as_ref().unwrap().voices.iter().map(|v| v.panel).collect::<Vec<_>>(), [1, 2]);
                assert!(h.rules.iter().all(|r| r.target.field != "coarse_semitones"));
                assert_eq!(h.held_notes.as_ref().unwrap().panel, 3);
                let shared = Analog { tuning, route: 0, articulation: Articulation::Shared }.policy(db).unwrap();
                let air = Analog { tuning, route: 0, articulation: Articulation::BrightAir }.policy(db).unwrap();
                assert_eq!(air.panel_detune_cents(), cents);
                assert_eq!(air.spec().voice_gate_dbfs, s.voice_gate_dbfs);
                assert_eq!(air.spec().sung_notes, shared.spec().sung_notes);
                assert!(!air.spec().vocoder && air.spec().key_voice.is_none());
                let both = shared.spec();
                assert_eq!(shared.panel_detune_cents(), cents);
                assert_eq!(both.voice_gate_dbfs, h.voice_gate_dbfs);
                assert!(!both.vocoder && both.key_voice.is_none() && both.switches.is_empty());
                assert_eq!(both.sung_notes.as_ref().unwrap().voices.iter().map(|v| (v.panel, v.semitones)).collect::<Vec<_>>(), [(1, 0), (2, 0)]);
                use ps3300_core::codec::OctaveFootage::{Ft4, Ft8};
                let setup = both.setup.as_ref().unwrap();
                assert_eq!(setup.all_panels.as_ref().unwrap().scale, Some(Ft8));
                assert_eq!(setup.panel(1).unwrap().scale, Some(Ft8));
                let lifted = Analog { tuning, route: 0, articulation: Articulation::SharedOctave }.policy(db).unwrap();
                assert_eq!(lifted.spec().setup.as_ref().unwrap().panel(1).unwrap().scale, Some(Ft4));
                assert_eq!(lifted.spec().rules, both.rules);
                assert_eq!(both.held_notes.as_ref().unwrap().panel, 3);
                for (panel, input) in [(1, PolicyInput::VoiceF1Hz), (2, PolicyInput::VoiceUpperPeakHz), (3, PolicyInput::VoiceHfCentroidHz)] {
                    assert_eq!(both.rules.iter().filter(|r| r.input == input && r.target.panels.as_deref() == Some(&[panel])
                        && r.target.field.starts_with("reso_")).count(), 3);
                }
                for panel in 1..=3 {
                    for field in ["reso_1", "reso_2", "reso_3", "ch_volume"] {
                        for recipe in [s, spec, h, both, air.spec()] {
                            assert_eq!(recipe.rules.iter().filter(|r| r.target.field == field && r.target.panels.as_deref() == Some(&[panel])).count(), 1);
                        }
                    }
                }
            }
        }
    }
}
