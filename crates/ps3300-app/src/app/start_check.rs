//! A private level check uses peak windows from the existing inputs.
//! It never records a take or makes a call live by completing a check.
use super::*;
use ps3300_audio::{HubInput, Role, call::CallStatus};
use ps3300_mcp::settings_tools::home_of;

#[derive(Default)]
pub(super) struct Check {
    run: Option<Run>,
    message: String,
    loop_review: Option<egui::Id>,
}
#[derive(Default)]
struct Quiet {
    samples: Vec<f32>,
    since: Option<Instant>,
    ready: bool,
}
impl Quiet {
    fn sample(&mut self, db: f32, now: Instant) -> Option<f32> {
        if !db.is_finite() || db > -35. {
            self.samples.clear();
            self.since = None;
            return None;
        }
        self.samples.push(db);
        let start = *self.since.get_or_insert(now);
        self.ready = now.duration_since(start).as_secs_f32() >= 1.8 && self.samples.len() >= 12;
        self.ready.then(|| percentile(&self.samples, 80))
    }
}
struct Run {
    inputs: [Arc<HubInput>; 2],
    output: Arc<ps3300_audio::call::CallOutput>,
    previous: [u64; 2],
    input_versions: [u64; 2],
    input_health: [ps3300_audio::HubStats; 2],
    output_errors: u64,
    gaps: u64,
    start: Instant,
    quiet: Quiet,
    spoken: Vec<f32>,
    voice_start: Option<Instant>,
    floor: f32,
    synth: f32,
    muted: u64,
    instrument_epoch: u64,
    last: Instant,
}

fn percentile(x: &[f32], p: usize) -> f32 {
    let mut v = x.to_vec();
    v.sort_by(f32::total_cmp);
    v[(v.len() - 1) * p / 100]
}

fn balance(floor: f32, words: &[f32], synth: f32, level: f32) -> Result<f32, &'static str> {
    if words.len() < 30
        || !floor.is_finite()
        || !synth.is_finite()
        || !words.iter().all(|x| x.is_finite())
    {
        return Err("Incomplete reading. Run the check again.");
    }
    if !(0.0..=1.).contains(&level) || level <= 0. {
        return Err("Set an audible call level in Settings.");
    }
    if words.iter().any(|&x| x >= -2.) {
        return Err("Mic close to clipping. Lower interface gain and retry.");
    }
    let voice = percentile(words, 90);
    if voice < -32.
        || voice - floor < 15.
        || words
            .iter()
            .filter(|&&x| x > floor + 12. && x > -38.)
            .count()
            < 12
    {
        return Err("Too little clear speech. Move closer, reduce room noise and retry.");
    }
    if synth > voice - 12. {
        return Err("Synth is competing with speech. Release keys and retry.");
    }
    let mix = 10f32.powf((-12. - voice) / 20.).min(1.);
    if voice + 20. * (mix * level).log10() < -30. {
        return Err("Voice still too quiet. Raise mic gain or call level and retry.");
    }
    Ok(mix)
}

impl Run {
    fn begin(h: &AudioHub, c: &CallStatus) -> Result<Self, &'static str> {
        if !c.private
            || c.private_replay
            || c.private_instrument
            || c.inputs_changed
            || !c.live
            || c.problem.is_some()
            || c.voice_note.is_some()
            || c.device.as_deref() != Some("PS-3300 Call")
            || c.voice_input.is_none()
            || h.vocoded().is_some()
            || h.looper().is_some()
        {
            return Err(
                "Select PS-3300 Call, enable both inputs and stop Vocoder and loops first.",
            );
        }
        let inputs = [
            h.input(Role::Mic).ok_or("Connect a mic.")?,
            h.input(Role::Synth).ok_or("Choose the Synth audio input in Settings.")?,
        ];
        if inputs[0].device == inputs[1].device && inputs[0].channel == inputs[1].channel {
            return Err("Choose separate mic and synth channels.");
        }
        let now = Instant::now();
        Ok(Self {
            output: h.call_output().ok_or("Call output unavailable.")?,
            previous: inputs.each_ref().map(|i| i.written()),
            input_versions: c.input_versions,
            input_health: inputs.each_ref().map(|i| i.stats()),
            output_errors: c.stream_errors,
            inputs,
            gaps: c.underruns,
            start: now,
            quiet: Quiet::default(),
            spoken: vec![],
            voice_start: None,
            floor: -100.,
            synth: -120.,
            muted: c.muted_buffers,
            instrument_epoch: c.instrument_epoch,
            last: now,
        })
    }
    // Check on the last frame and again before saving. An error can arrive
    // between meter samples even when the next callback is already live.
    fn validate(&self, h: &AudioHub, c: &CallStatus) -> Result<(), &'static str> {
        if c.stream_errors != self.output_errors || c.underruns != self.gaps {
            return Err("Call output was interrupted. Check the output and retry.");
        }
        if !c.private
            || c.private_replay
            || c.private_instrument
            || c.inputs_changed
            || !c.live
            || c.problem.is_some()
            || c.input_versions != self.input_versions
            || c.instrument_epoch != self.instrument_epoch
            || h.vocoded().is_some()
            || h.looper().is_some()
            || !h
                .call_output()
                .is_some_and(|x| Arc::ptr_eq(&x, &self.output))
        {
            return Err("Call route or stream changed. Check Settings and retry.");
        }
        for (i, role) in [Role::Mic, Role::Synth].into_iter().enumerate() {
            let input = &self.inputs[i];
            if !h.input(role).is_some_and(|v| Arc::ptr_eq(&v, input)) {
                return Err("Input changed. Check both meters and retry.");
            }
            // Another reader falling behind does not lose our meter samples.
            let (before, now) = (&self.input_health[i], input.stats());
            if !input.is_live() || now.stream_errors != before.stream_errors
                || now.dropped_callbacks != before.dropped_callbacks
            {
                return Err(match role {
                    Role::Mic => "Microphone was interrupted. Check the mic and retry.",
                    Role::Synth => "Synth input was interrupted. Check it and retry.",
                });
            }
        }
        Ok(())
    }

    fn tick(
        &mut self,
        h: &AudioHub,
        c: &CallStatus,
        ui: &mut Ui,
    ) -> Result<Option<f32>, &'static str> {
        self.validate(h, c)?;
        let now = Instant::now();
        let age = now.duration_since(self.start).as_secs_f32();
        if age < 0.65 {
            ui.label("Checking that call output is muted…");
            return Ok(None);
        }
        if c.muted_buffers <= self.muted {
            return Err("Could not verify mute. Check Call output.");
        }
        if age > 60. && self.voice_start.is_none() {
            return Err(if self.quiet.ready {
                "No clear phrase yet. Retry when ready."
            } else {
                "No quiet interval. Lower mic gain and retry."
            });
        }
        if now.duration_since(self.last) >= Duration::from_millis(80) {
            let mut db = [0.; 2];
            for (i, x) in self.inputs.iter().enumerate() {
                if x.written() <= self.previous[i] {
                    return Err("Input changed or stopped. Check both meters and retry.");
                }
                self.previous[i] = x.written();
                db[i] = x
                    .level_reading(0.12)
                    .ok_or("Missing or invalid input samples.")?;
            }
            self.last = now;
            if !self.quiet.ready {
                if let Some(floor) = self.quiet.sample(db[0], now) {
                    self.floor = floor;
                }
            } else {
                if db[0] > -38. && db[0] > self.floor + 12. {
                    self.voice_start.get_or_insert(now);
                }
                if self.voice_start.is_some() {
                    self.spoken.push(db[0]);
                    self.synth = self.synth.max(db[1]);
                }
            }
        }
        if !self.quiet.ready {
            ui.colored_label(
                KORG_ORANGE,
                RichText::new("Wait for GO · two quiet seconds")
                    .strong()
                    .size(18.),
            );
            if age > 5. {
                ui.label("Background sound pauses the check. Stay quiet or lower mic gain.");
            }
            ui.add(egui::ProgressBar::new(
                self.quiet
                    .since
                    .map_or(0., |start| now.duration_since(start).as_secs_f32() / 1.8),
            ));
        } else {
            ui.colored_label(
                VFD_CYAN,
                RichText::new("GO  ·  Speak normally for five seconds")
                    .strong()
                    .size(18.),
            );
            ui.label("“Please check the sound. Five friends can hear each word clearly.”");
            if let Some(t) = self.voice_start {
                let elapsed = now.duration_since(t).as_secs_f32();
                ui.add(egui::ProgressBar::new(elapsed / 5.));
                if elapsed >= 5. {
                    return balance(self.floor, &self.spoken, self.synth, c.level).map(Some);
                }
            } else {
                ui.label(format!(
                    "Room {:.0} dBFS · waiting for your voice",
                    self.floor
                ));
            }
        }
        Ok(None)
    }
}

fn unmute_id(c: &CallStatus) -> impl std::hash::Hash + Eq + std::fmt::Debug + use<> {
    let effect = c.vocoder_mix.map(|m| (m.blend as u8, m.fine_articulation, m.color));
    ("unmute", c.stream_id, c.instrument_epoch, c.input_versions, c.voice_mix.to_bits(), c.level.to_bits(), effect, c.loop_mix, c.vocoder_review)
}

fn unmute_label(c: &CallStatus) -> &'static str {
    if c.loop_mix {
        return match c.direct_mic_gain {
            Some(gain) if gain > 0. => "Unmute loop mix with direct mic",
            Some(_) => "Unmute loop mix · direct mic at 0%",
            None => "Unmute loop mix without a separate mic",
        };
    }
    if c.voice_input.is_some() {
        if c.voice_mix > 0. {
            "Unmute mix with direct mic"
        } else {
            "Unmute mix · direct mic at 0%"
        }
    } else if let Some(mix) = c.vocoder_mix {
        use ps3300_audio::vocoder::VoiceBlend::*;
        match mix.blend {
            SynthOnly => "Unmute Vocoder · Synth only",
            Consonants => "Unmute Vocoder · Consonants",
            Speech => "Unmute Vocoder · Speech focus",
        }
    } else {
        "Unmute mix without a separate mic"
    }
}

impl Ps3300App {
    pub(super) fn mute_call(&self) -> Result<(), String> {
        // Silence the current stream even if preferences are unavailable.
        self.hub.set_call_private(true);
        let saved = match home_of(&self.engine) {
            Some(home) => std::fs::write(home.path().with_extension("call-private"), b"mute").map_err(|e| e.to_string()),
            None => Err("Settings unavailable.".into()),
        };
        saved.map_err(|why| {
            tracing::warn!("Mute Call was not saved, so Call is muted for this session only: {why}");
            format!("Muted for this session only. {why}")
        })
    }

    pub(super) fn sound_check(&mut self, ui: &mut Ui, c: &CallStatus) {
        let processed = c.synth_input.as_deref() == Some(ps3300_audio::vocoder::OUTPUT_NAME);
        if !c.loop_mix || !c.private || !c.live || c.inputs_changed || c.problem.is_some() {
            self.start.check.loop_review = None;
        }
        if c.loop_mix {
            ui.colored_label(WARN_ORANGE, "Loop mix can send recorded speech and live Vocoder changes.");
        }
        if !c.private {
            if c.loop_mix {
                if ui.button("Mute loop mix").clicked() {
                    self.start.check.message = self.mute_call().err().unwrap_or_default();
                }
                return;
            }
            if processed {
                if ui.button("Mute Vocoder").clicked() {
                    self.start.check.message = self.mute_call().err().unwrap_or_default();
                }
                return;
            }
            if ui.button("Mute call & check my voice").clicked() {
                self.start.check.message = self
                    .mute_call()
                    .map(|_| match Run::begin(&self.hub, &self.hub.call_status()) {
                        Ok(run) => {
                            self.start.check.run = Some(run);
                            String::new()
                        }
                        Err(e) => e.into(),
                    })
                    .unwrap_or_else(|e| e);
            }
            ui.small("Uses existing meters. Mutes this app’s call feed only. Other microphone routes stay live.");
            return;
        }
        ui.colored_label(KORG_ORANGE, "PRIVATE  ·  Call feed muted until you unmute");
        ui.small("Use headphones. Other apps may still use your physical mic. No take saved.");
        for (role, name) in [(Role::Mic, "Mic"), (Role::Synth, "Synth")] {
            if let Some(x) = self
                .hub
                .input(role)
                .filter(|x| x.is_live())
                .and_then(|x| x.level_reading(0.12))
            {
                ui.add(
                    egui::ProgressBar::new(((x + 65.) / 65.).clamp(0., 1.))
                        .text(format!("{name}   {x:.0} dBFS")),
                );
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(45));
        let check = &mut self.start.check;
        if let Some(run) = &mut check.run {
            if ui.button("Cancel check · stay muted").clicked() {
                check.run = None;
                return;
            }
            match run.tick(&self.hub, c, ui) {
                Ok(None) => return,
                Err(e) => {
                    tracing::warn!("Private voice check stopped. {e}");
                    check.message = e.into();
                }
                Ok(Some(mix)) => {
                    let saved = home_of(&self.engine)
                        .ok_or_else(|| "Settings unavailable.".to_owned())
                        .and_then(|home| {
                            home.change_if(&self.engine, "private voice check", |s| {
                                run.validate(&self.hub, &self.hub.call_status()).map_err(str::to_owned)?;
                                if !s.call_output.on
                                    || s.call_output.level != c.level
                                    || s.call_output.voice_mix != c.voice_mix
                                {
                                    return Err("Settings changed. Repeat the check.".into());
                                }
                                s.call_output.voice_mix = mix;
                                Ok(())
                            })
                        });
                    check.message = match saved {
                        Ok(_) if (self.hub.call_status().voice_mix - mix).abs() < 0.001 => format!(
                            "Room {:.0} · speech {:.0} dBFS · voice mix set to {:.0}%. Check in Zoom before joining.",
                            run.floor,
                            percentile(&run.spoken, 90),
                            mix * 100.
                        ),
                        Ok(_) => "Could not confirm mix. Review Settings.".into(),
                        Err(e) => e,
                    };
                }
            }
            check.run = None;
        }
        if !check.message.is_empty() {
            ui.label(&check.message);
        } else if !processed && !c.loop_mix {
            ui.label("Your saved voice mix is in use. Recheck if your room or mic has changed.");
        }
        if !processed && !c.loop_mix && ui.button("Check my voice").clicked() {
            match Run::begin(&self.hub, c) {
                Ok(r) => {
                    check.run = Some(r);
                    check.message.clear();
                }
                Err(e) => check.message = e.into(),
            }
        }
        ui.add_space(8.);
        if check.run.is_none() {
            if c.inputs_changed {
                ui.colored_label(WARN_ORANGE, "Call is muted. Wait for the selected inputs, then check the mix again.");
            }
            let enabled = c.live && !c.inputs_changed && c.level > 0. && c.device.as_deref() == Some("PS-3300 Call") && c.problem.is_none();
            if c.loop_mix {
                let id = ui.make_persistent_id(unmute_id(c));
                let mut reviewed = enabled && check.loop_review == Some(id);
                ui.push_id(("loop_review", id), |ui| {
                    ui.add_enabled(enabled, egui::Checkbox::new(&mut reviewed, "I understand the call will include the loop mix"));
                });
                check.loop_review = reviewed.then_some(id);
                if !reviewed {
                    return;
                }
            }
            // A pointer press on one route must never release on a different one.
            let clicked = ui.push_id(unmute_id(c), |ui| {
                ui.add_enabled(enabled, egui::Button::new(unmute_label(c))).clicked()
            }).inner;
            if clicked {
                check.loop_review = None;
                check.message = self.hub.unmute_reviewed_call(c).err().unwrap_or_default();
            }
            ui.small("Switching inputs or reopening the output mutes Call again.");
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unmute_names_the_attached_mic_even_when_its_gain_is_zero() {
        let mut c = CallStatus { voice_input: Some("interface".into()), voice_mix: 0.5, ..Default::default() };
        assert_eq!(unmute_label(&c), "Unmute mix with direct mic");
        c.voice_mix = 0.;
        assert_eq!(unmute_label(&c), "Unmute mix · direct mic at 0%");
        c.voice_input = None;
        assert_eq!(unmute_label(&c), "Unmute mix without a separate mic");
    }

    #[test]
    fn private_check_discriminates_faults_at_the_end_of_the_phrase() {
        use ps3300_audio::call::{CallConfig, CallDevices, CallOutput, OutputDevice};
        let mut failures = Vec::new();
        for case in ["clean", "reader", "mic", "synth", "output", "reselected"] {
            let hub = Arc::new(AudioHub::new());
            let (mic, mut mw) = HubInput::synthetic("Test Mic", 0, 48000);
            let (synth, mut sw) = HubInput::synthetic("Test Synth", 0, 48000);
            mw.stream_error(); // before this check
            mw.push(&[0.15; 7200]);
            sw.push(&[0.001; 7200]);
            hub.insert(Role::Mic, mic.clone());
            hub.insert(Role::Synth, synth.clone());
            hub.set_call_private(true);
            hub.start_call(&CallConfig { device: None, voice_mix: 0.5, level: 1. }, Arc::new(CallDevices {
                list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
                open: Box::new(|name, s, m, l| {
                    let out = CallOutput::synthetic(name, s, m, l);
                    out.mark_callback();
                    Ok(out)
                }),
                watch: false, installed: || false, default: || None,
            })).unwrap();
            let out = hub.call_output().unwrap();
            let mut run = Run::begin(&hub, &hub.call_status()).unwrap();
            // A valid phrase finishing between two 80 ms level samples.
            run.start -= Duration::from_secs(10);
            run.quiet.ready = true;
            run.floor = -56.;
            run.synth = -55.;
            run.spoken = vec![-16.; 52];
            run.voice_start = Some(Instant::now() - Duration::from_secs(6));
            match case {
                "reader" => {
                    mic.note_reader_overrun();
                    run.last -= Duration::from_millis(100);
                }
                "mic" => mw.stream_error(),
                "synth" => sw.stream_error(),
                "output" => out.counters().stream_error(),
                "reselected" => {
                    hub.insert(Role::Mic, HubInput::synthetic("Test Mic", 0, 48000).0);
                    hub.insert(Role::Mic, mic);
                }
                _ => {}
            }
            mw.push(&[0.15; 480]);
            sw.push(&[0.001; 480]);
            assert_eq!(out.mixer().next(32), &[0.; 32]);
            out.mark_callback();
            let status = hub.call_status();
            assert!(status.private && status.live && !status.inputs_changed);
            let mut result = None;
            let _ = egui_kittest::Harness::new_ui(|ui| {
                result.get_or_insert_with(|| run.tick(&hub, &status, ui));
            });
            let result = result.unwrap();
            let pass = match case {
                "clean" | "reader" => matches!(result, Ok(Some(_))),
                "mic" => result.is_err_and(|e| e.contains("Microphone")),
                "synth" => result.is_err_and(|e| e.contains("Synth input")),
                "output" => result.is_err_and(|e| e.contains("Call output")),
                _ => result.is_err_and(|e| e.contains("changed")),
            };
            if !pass { failures.push((case, result)); }
            assert!(hub.call_private());
            assert_eq!(out.levels().get(), (0.5, 1.));
            assert!(Run::begin(&hub, &hub.call_status()).is_ok());
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn a_press_cannot_carry_over_to_a_different_vocoder_mix() {
        use ps3300_audio::vocoder::{VocoderMix, VoiceBlend::*};
        let mut c = CallStatus::default();
        let mut ids = std::collections::HashSet::from([unmute_id(&c)]);
        c.instrument_epoch += 2;
        assert!(ids.insert(unmute_id(&c)));
        c.input_versions[1] += 2;
        assert!(ids.insert(unmute_id(&c)), "a replay completed during the press");
        c.loop_mix = true;
        assert!(ids.insert(unmute_id(&c)));
        c.vocoder_review = Some(1);
        assert!(ids.insert(unmute_id(&c)));
        c.vocoder_review = Some(2);
        assert!(ids.insert(unmute_id(&c)), "Vocoder restarted behind the loop during the press");
        c.loop_mix = false;
        for (blend, name) in [(SynthOnly, "Synth only"), (Consonants, "Consonants"), (Speech, "Speech focus")] {
            for fine_articulation in [false, true] {
                c.vocoder_mix = Some(VocoderMix { blend, fine_articulation, color:Default::default() });
                assert!(unmute_label(&c).ends_with(name));
                assert!(ids.insert(unmute_id(&c)));
                if blend == SynthOnly && fine_articulation {
                    c.vocoder_mix.as_mut().unwrap().color.bass_db = 3;
                    assert!(ids.insert(unmute_id(&c)));
                }
            }
        }
    }

    #[test]
    fn early_speech_restarts_room_check_without_contaminating_the_floor() {
        let t = Instant::now();
        let mut q = Quiet::default();
        for n in 0..=30 {
            let db = if n == 12 {
                -16.
            } else if n < 12 {
                -36.
            } else {
                -47.
            };
            assert_eq!(q.sample(db, t + Duration::from_millis(n * 100)), None);
        }
        assert_eq!(q.sample(-47., t + Duration::from_millis(3100)), Some(-47.));
        assert!(q.ready);
    }
    #[test]
    fn balance_accepts_clear_voice_and_keeps_headroom() {
        assert!((balance(-62., &[-6.; 50], -50., 1.).unwrap() - 0.501).abs() < 0.001);
        assert_eq!(balance(-60., &[-22.; 50], -55., 1.), Ok(1.));
    }
    #[test]
    fn unsafe_or_incomplete_levels_never_pass() {
        for (floor, voice, synth, level) in [
            (-50., -50., -60., 1.),
            (-28., -17., -50., 1.),
            (-60., -1., -40., 1.),
            (-60., -18., -21., 1.),
            (-60., f32::NAN, -55., 1.),
            (-60., -20., -50., 0.),
        ] {
            assert!(balance(floor, &[voice; 50], synth, level).is_err());
        }
        let mut click = [-70.; 50];
        click[2] = -6.;
        assert!(balance(-70., &click, -65., 1.).is_err());
        assert!(balance(-60., &[-20.; 12], -50., 1.).is_err());
    }
}
