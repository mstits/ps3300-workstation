//! Task-based navigation. Switching tabs never starts a policy, captures audio,
//! changes settings, or asks an agent for control.
use super::*;
use ps3300_audio::{Role as Input, vocoder::VoiceColor};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Task {
    #[default]
    Create,
    Play,
    Discover,
    Learn,
    Call,
    Voice,
    Sentence,
    Agent,
}
#[derive(Default)]
pub(super) struct Start {
    pub(super) open: bool,
    task: Task,
    pub(super) check: super::start_check::Check,
    tuning: super::stage_switch::Tuning,
    articulation: super::stage_switch::Articulation,
    pub(super) saved: super::saved_speech::Saved,
    pub(super) recording: super::say_recording::SayRecording,
    /// Tests: say nothing of what came late.
    #[cfg(test)]
    pub(super) on_a_calm_mac: bool,
    notice: String,
    /// Where the toolbar ends, which the window stays under.
    pub(super) below: f32,
}

impl Task {
    const TABS: [(Self, &'static str); 5] = [
        (Self::Create, "Create"),
        (Self::Play, "Play"),
        (Self::Voice, "Transform"),
        (Self::Discover, "Discover"),
        (Self::Learn, "Learn"),
    ];
    fn group(self) -> Self {
        match self {
            Self::Agent => Self::Create,
            Self::Call | Self::Sentence => Self::Voice,
            t => t,
        }
    }
}
impl Start {
    pub(super) fn show_voice(&mut self) {
        self.task = Task::Voice;
        self.notice.clear();
        self.open = true;
    }

    pub(super) fn show_muted(&mut self) {
        self.task = Task::Call;
        self.notice.clear();
        self.open = true;
    }

    /// Open the page that plays kept sounds and sentences, with nothing on it of what the last one said.
    pub(super) fn show_sentence(&mut self) {
        self.task = Task::Sentence;
        self.notice.clear();
        self.saved.own.give_up("another sound was opened to play");
        self.saved = Default::default();
        self.open = true;
    }

    fn call_state(c: &ps3300_audio::call::CallStatus) -> (bool, String) {
        if let Some(p) = &c.problem {
            return (false, format!("Check output · {p}"));
        }
        if !c.on {
            return (false, "Call output is off".into());
        }
        let Some(d) = c.device.as_deref() else {
            return (false, "Choose a call output device".into());
        };
        if !c.live {
            return (false, format!("{d} is waiting for audio"));
        }
        if c.inputs_changed {
            return (false, format!("{d} · input changed or unavailable. Check the route before speaking."));
        }
        if c.private {
            return (false, format!("{d} is muted"));
        }
        if c.level <= 0. || !c.level.is_finite() {
            return (false, "Call level is muted".into());
        }
        if c.last_buffer_muted {
            return (false, format!("{d} is waiting for fresh audio · check both inputs if this persists"));
        }
        if c.mic_waiting {
            return (false, format!("{d} is open · direct mic waiting for fresh audio"));
        }
        (true, format!("Call output open · {d}"))
    }
}

/// The tones a voice can take, by the name on their button. The voices are listed under them in the
/// same window, so no tone has a voice's name.
const TONES: [(&str, VoiceColor); 4] = [
    ("Neutral", VoiceColor { bass_db: 0, treble_db: 0, character: 0 }),
    ("Warm", VoiceColor { bass_db: 3, treble_db: -1, character: 20 }),
    ("Crisp", VoiceColor { bass_db: -2, treble_db: 3, character: 10 }),
    ("Metal", VoiceColor { bass_db: -3, treble_db: 2, character: 90 }),
];

impl Ps3300App {
    fn stop_analog_speech_button(&mut self, ui: &mut Ui) {
        if ui.button("Stop analog speech").clicked() {
            self.choose_stage_mode(super::stage_switch::StageMode::Off);
        }
        ui.small("Release the keys before stopping.");
    }

    fn analog_speech_controls(&mut self, ui: &mut Ui) -> bool {
        use super::stage_switch::{Articulation, StageMode, Tuning};
        ui.heading("Hear the PS-3300 speak");
        ui.label("Experimental · listen through the synth outputs. Your voice moves the controls. No direct mic mix.");
        if let Some(active) = self.stage_switch.articulation() {
            ui.colored_label(VFD_CYAN, format!("Stage · Voice · {}", active.title()));
            ui.horizontal_wrapped(|ui| self.stop_analog_speech_button(ui));
            return false;
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.start.articulation, Articulation::Original, "Follow pitch");
            ui.selectable_value(&mut self.start.articulation, Articulation::Harmonics, "Harmonics");
            let shared = self.start.articulation.is_shared();
            if ui.selectable_label(shared, "Shared voice").clicked() && !shared {
                self.start.articulation = Articulation::Shared;
            }
            ui.selectable_value(&mut self.start.articulation, Articulation::Independent, "Independent vowel");
        });
        if self.start.articulation.is_shared() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().button_padding.x = 4.;
                ui.spacing_mut().item_spacing.x = 4.;
                ui.selectable_value(&mut self.start.articulation, Articulation::Shared, "Standard");
                ui.selectable_value(&mut self.start.articulation, Articulation::BrightAir, "Bright air");
                ui.selectable_value(&mut self.start.articulation, Articulation::QuickSpeech, "Quick speech");
                ui.selectable_value(&mut self.start.articulation, Articulation::StrongerSpeech, "Stronger speech");
                ui.selectable_value(&mut self.start.articulation, Articulation::SharedOctave, "Raise CENTER one octave");
            });
        }
        let hint = match self.start.articulation {
            Articulation::Original => "LEFT and CENTER follow your pitch. RIGHT adds consonants. Hold a key to choose the pitch.",
            Articulation::Harmonics => "CENTER sings an octave above LEFT. The resonators shape your vowels. RIGHT adds breath.",
            Articulation::Shared => "LEFT and CENTER sing the same note. Hold one pitch and say “ah, ee, oh” to move the upper harmonics. RIGHT adds breath.",
            Articulation::BrightAir => "Try “see, she, tea” on one pitch. RIGHT follows the hiss with three resonators. LEFT and CENTER sing together.",
            Articulation::QuickSpeech => "Say “six red roses” at a normal pace. LEFT and CENTER pick up each syllable sooner. RIGHT shapes the s sounds.",
            Articulation::StrongerSpeech => "Louder than Quick speech. Lower the listening volume first.\nOne run only. Sensitivity controls mic response.",
            Articulation::SharedOctave => "CENTER sings one octave higher. Try a low phrase and listen for the change in the vowels.",
            Articulation::Independent => "LEFT follows your pitch. CENTER holds one key and bends it to shape vowels. RIGHT adds air.",
        };
        if self.start.articulation == Articulation::StrongerSpeech {
            ui.colored_label(WARN_ORANGE, hint);
        } else {
            ui.label(hint);
        }
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.start.tuning, Tuning::Keep, "Keep tuning");
            ui.selectable_value(&mut self.start.tuning, Tuning::Unison, "Unison");
            ui.selectable_value(&mut self.start.tuning, Tuning::Spread, "5 cent spread");
        });
        if self.start.tuning != Tuning::Keep {
            ui.label("Temporarily retunes all 36 temperament knobs. Check tuning after stopping.");
        }
        let ready = self.stage_switch.analog_ready(self.start.tuning);
        if ui.add_enabled(ready.is_ok(), egui::Button::new("Start analog speech on Stage")).clicked() {
            match self.stage_switch.prepare_analog(self.start.tuning, self.start.articulation) {
                Ok(()) => {
                    self.stage = true;
                    self.choose_stage_mode(StageMode::Voice);
                    self.start.tuning = Tuning::Keep;
                    return true;
                }
                Err(why) => self.start.notice = why.into(),
            }
        }
        if let Err(why) = ready {
            ui.colored_label(WARN_ORANGE, why);
        } else {
            ui.small("Keep Call muted. Release keys, then press STOP or PATCH.");
        }
        false
    }

    pub(super) fn voice_blend_control(&self, ui: &mut Ui) {
        use ps3300_audio::vocoder::VoiceBlend::{Consonants, Speech, SynthOnly};
        use std::sync::atomic::Ordering;
        let Some((control, detail)) = self.hub.vocoder_controls() else {
            ui.small("To make the synth speak, start Vocoder on Stage. Return here to adjust the words.");
            return;
        };
        let mut blend = control.get();
        ui.small("Mic blend for this run · affects calls and recordings");
        ui.horizontal_wrapped(|ui| {
            for (mode, name) in [(SynthOnly, "Synth only"), (Consonants, "Consonants"), (Speech, "Speech focus")] {
                if ui.selectable_value(&mut blend, mode, name).changed() {
                    control.set(mode);
                }
            }
        });
        ui.label(match blend {
            SynthOnly => "Your voice shapes the synth. No direct mic blend. Some words may be harder to hear.",
            Consonants => "High sounds like S and T come from the mic, even when the synth is quiet.",
            Speech => "Your recognizable voice comes through even when the synth is quiet.",
        });
        let mut on = detail.load(Ordering::Relaxed);
        if ui.button("Voice puppet · synth only").on_hover_text("Start with fine speech detail and neutral tone. Leaves the call routing and character dials alone.").clicked() {
            control.set(SynthOnly);
            control.set_color(Default::default());
            detail.store(true, Ordering::Relaxed);
            on = true;
            blend = SynthOnly;
        }
        if ui.checkbox(&mut on, "Fine articulation").on_hover_text("Follow speech more closely with the synth.").changed() {
            detail.store(on, Ordering::Relaxed);
        }
        if blend == SynthOnly && on {
            ui.small("Voice puppet · your speech shapes the instrument. No dry mic after the fade. Mute Call before experimenting.");
            let mut c = control.color();
            let before = c;
            ui.horizontal_wrapped(|ui| {
                for (name,tone) in TONES {
                    ui.selectable_value(&mut c,tone,name);
                }
            });
            ui.add(egui::Slider::new(&mut c.character,0..=100).text("Character").suffix("%"))
                .on_hover_text("At 0 follow the fine speech spectrum. At 100 use the broader vocoder bands and the character’s mouth shape.");
            ui.add(egui::Slider::new(&mut c.bass_db,-6..=6).text("Bass").suffix(" dB"));
            ui.add(egui::Slider::new(&mut c.treble_db,-6..=6).text("Treble").suffix(" dB"));
            if c!=before { control.set_color(c); }
            ui.small("These controls last for this run. Use Voices to blend in a saved character.");
        }
    }

    /// The current control values, not a claim that the three panels
    /// can be metered independently from one summed synth input.
    fn analog_listening(&mut self, ui: &mut Ui, c: &ps3300_audio::call::CallStatus) {
        self.start.check = Default::default();
        ui.heading("Listen through the PS-3300");
        let sending = c.instrument_only && !c.private;
        if sending {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(WARN_ORANGE, "Sending synth to Call");
                if ui.button("Mute instrument").clicked() {
                    self.hub.set_call_private(true);
                }
            });
            ui.label("PS-3300 Call receives this input. The direct mic and loop stay out.");
        } else {
            ui.colored_label(VFD_CYAN, "Analog speech · Call muted");
            ui.label("Speak to move the controls. Check that you hear only the synth on this input.");
        }
        ui.add_space(6.);
        if let Some(input) = self.hub.instrument_return() {
            ui.strong(format!("Synth audio input · {} · input {}", input.device, input.channel + 1));
            if let Some(db) = input.level_reading(0.15).filter(|db| db.is_finite()) {
                ui.horizontal(|ui| {
                    ui.monospace(format!("{db:.0} dBFS"));
                    ui.add(egui::ProgressBar::new(((db + 72.) / 72.).clamp(0., 1.)));
                });
            } else {
                ui.small("Waiting for a level…");
            }
        } else {
            ui.colored_label(WARN_ORANGE, "Input changed or stopped. Check the microphone and the synth input.");
        }
        self.replay_panels(ui);
        ui.separator();
        if sending {
            ui.small("Stopping also mutes Call.");
        } else if c.instrument_only && c.loop_note.is_some() {
            ui.colored_label(WARN_ORANGE, "Choose individual devices in Settings. A group can include a second mic.");
        } else if c.instrument_ready {
            ui.label("PS-3300 Call will receive this input only. The app leaves out the mic and loop.");
            ui.push_id(("send return", c.stream_id, c.instrument_epoch, c.input_versions, c.level.to_bits(), c.instrument_gap), |ui| {
                if ui.button("Send instrument only").clicked() {
                    self.start.notice = self.hub.send_instrument_only(c).err().unwrap_or_default();
                }
            });
        } else if let Some(reason) = &c.problem {
            ui.colored_label(WARN_ORANGE, reason);
        } else if c.device.as_deref() != Some(ps3300_audio::call::DEFAULT_DEVICE) || c.level <= 0. {
            ui.small("To send, choose PS-3300 Call in Settings and check the output level.");
        } else if c.stream_errors > 0 {
            ui.colored_label(WARN_ORANGE, "Call reported an error. Reopen the output in Settings.");
        } else {
            ui.small("Waiting for the live instrument and PS-3300 Call…");
        }
        if !self.start.notice.is_empty() {
            ui.colored_label(WARN_ORANGE, &self.start.notice);
        }
        if let Some(active) = self.stage_switch.articulation() {
            ui.horizontal_wrapped(|ui| {
                ui.strong(active.title());
                self.stop_analog_speech_button(ui);
            });
        }
        ui.ctx().request_repaint_after(Duration::from_millis(45));
    }

    pub(super) fn replay_panels(&self, ui: &mut Ui) {
        use ps3300_core::{cc::mixer, codec::cc_to_switch};
        let patch = self.engine.live_patch();
        ui.separator();
        ui.strong("Panel controls");
        ui.small("Watch the mixer and three resonators on each panel. Values are MIDI settings (0 to 127).");
        for (i, panel) in activity::PANEL_NAMES.iter().enumerate() {
            let on = cc_to_switch(patch.get(CcTarget::Mixer, mixer::CH_ON[i]));
            let level = patch.get(CcTarget::Mixer, mixer::CH_VOLUME[i]);
            let [a, b, c] = [pn::RESO_1, pn::RESO_2, pn::RESO_3].map(|cc| patch.get(CcTarget::Panel(i as u8), cc));
            let label = if on { format!("{panel} · Mixer {level}") } else { format!("{panel} · Mixer off") };
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.colored_label(if on { VFD_CYAN } else { WARN_ORANGE }, label);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(format!("Resonators  {a:3}  {b:3}  {c:3}"));
                });
            });
            ui.add(egui::ProgressBar::new(if on { f32::from(level) / 127. } else { 0. }).desired_height(6.));
        }
    }

    pub(super) fn start_window(&mut self, ctx: &egui::Context) {
        let mut open = self.start.open;
        let mut close = false;
        let mut choosing_analog = false;
        // Clear of the toolbar wherever it is dragged, and in the middle of the window until it is.
        let mut room=ctx.content_rect();
        room.min.y=(self.start.below+4.).min(room.center().y);
        room.max.y-=4.;
        let height=room.height().min(565.);
        let top=(ctx.content_rect().center().y-height/2.).max(room.min.y);
        egui::Window::new("Start here").open(&mut open).order(VIEW_ORDER)
            .default_width(500.).default_height(height).min_width(385.).max_height(room.height())
            .vscroll(true).pivot(Align2::CENTER_TOP).default_pos(Pos2::new(room.center().x,top)).constrain_to(room)
            .show(ctx,|ui|{
                use sound_lab::Goal;
                ui.horizontal_wrapped(|ui|{
                    ui.spacing_mut().item_spacing.x=5.;
                    for (task,title) in Task::TABS{
                        if ui.selectable_label(self.start.task.group()==task,RichText::new(title).strong()).clicked(){
                            self.start.task=task;self.start.notice.clear();
                        }
                    }
                });
                ui.separator();
                let connected=self.engine_status().on_hardware();
                ui.horizontal(|ui|{
                    ui.colored_label(if connected{VFD_CYAN}else{WARN_ORANGE},if connected{"PS-3300 connected"}else{"Check MIDI connection"});
                    if ui.button("Settings").clicked(){crate::settings_ui::ask_to_open(ctx);close=true;}
                    if ui.button(RichText::new("PANIC").color(LED_RED)).clicked(){self.panic();}
                    heard_return::button(ui,None);
                });
                ui.separator();
                // The pages under Transform have no line to give.
                let full=self.start.task.group()==Task::Voice;
                heard_return::result(ui,!full,full);
                if self.start.task==Task::Play{self.performances_block(ui);}
                match self.start.task {
                    Task::Create|Task::Play|Task::Discover|Task::Learn=>{
                        let (heading,steps):(&str,&[(Goal,&str,&str)])=match self.start.task {
                            Task::Create=>("What do you have in mind?", &[
                                (Goal::Describe,"Describe a sound","Try a duck quack or warm pad. Compare three ideas before changing a dial."),
                                (Goal::Recording,"Match a recording","Choose a WAV. Compare its changing tone on all three panels, or play it from the keys."),
                                (Goal::Assistant,"Write a brief for an assistant","Review a patch that a connected AI assistant proposes.")]),
                            Task::Play=>("How would you like to play?", &[
                                (Goal::Motion,"Make my sound move","Choose a gesture and watch the panel curves. Play your own keys or test a single note."),
                                (Goal::Teach,"Teach a dial","Show two positions on one knob, or sketch a move silently. Play it back on your own keys."),
                                (Goal::Dial,"Explore one control","Set a range and compare three positions on the same sound."),
                                (Goal::Map,"Build a layered sound","Find measured sounds on the map and combine their layers.")]),
                            Task::Discover=>("Find a new direction", &[
                                (Goal::Ratings,"Follow my taste","Rate measured sounds. Try Explore farther for less familiar choices."),
                                (Goal::Map,"Browse my sound map","See how your saved sounds differ in brightness and attack."),
                                (Goal::Measure,"Add sounds to the map","Review a measurement plan. Running it plays the synth and measures the synth input.")]),
                            _=>("Get to know your instrument", &[
                                (Goal::LearnCutoff,"Hear what one dial does","Start with Cutoff. Compare Low and High with Hear idea."),
                                (Goal::Survey,"Explore my measurements","Compare the keys, envelopes and resonators across panels."),
                                (Goal::Instrument,"Understand pitch and tone","Inspect your keyboard and the history of your measurements."),
                                (Goal::Drift,"Check tuning as it warms up","Review pitch drift before making any adjustments."),
                                (Goal::Timing,"Investigate filter timing","Check response or plan a new panel test.")]),
                        };
                        ui.heading(heading);
                        ui.small("Opening a tool is silent. You decide when to play or apply changes.");
                        for &(goal,title,hint) in steps{
                            ui.add_space(9.);
                            if ui.add_sized([ui.available_width(),30.],egui::Button::new(RichText::new(title).strong().color(VFD_CYAN))).clicked(){
                                self.open_goal(goal);close=true;
                            }
                            ui.label(hint);
                        }
                        if self.start.task==Task::Create{
                            ui.separator();
                            if ui.button("Connect an assistant").clicked(){self.start.task=Task::Agent;}
                            if ui.button("Start with my voice").clicked(){self.start.show_voice();}
                        }
                    }
                    Task::Voice|Task::Call|Task::Sentence=>{
                        let c=self.hub.call_status();
                        ui.horizontal(|ui|{
                            ui.selectable_value(&mut self.start.task,Task::Voice,"Sing or speak");
                            let tab = if c.instrument_only && !c.private { "Call output" } else { "Private call check" };
                            ui.selectable_value(&mut self.start.task,Task::Call,tab);
                            ui.selectable_value(&mut self.start.task,Task::Sentence,"Play from the keys");
                        });
                        if self.start.task==Task::Sentence { self.saved_speech(ui); return; }
                        let call=self.start.task==Task::Call;
                        if c.private_instrument {
                            self.analog_listening(ui, &c);
                            return;
                        }
                        if c.private_replay {
                            self.start.check = Default::default();
                            ui.heading("Listen to the three panels");
                            ui.colored_label(VFD_CYAN, "Saved voice playing · Call muted");
                            ui.label("A recording is controlling the PS-3300. Listen to the synth.");
                            self.replay_panels(ui);
                            ui.add_space(12.);
                            ui.label("When playback ends, check your microphone here before unmuting.");
                            if let Some(reason) = &c.problem {
                                ui.colored_label(WARN_ORANGE, reason);
                            }
                            ui.ctx().request_repaint_after(Duration::from_millis(45));
                            return;
                        }
                        ui.heading(if call && c.loop_mix {"Review the loop mix"}else if call{"Speak clearly on a call"}else{"Play with your voice"});
                        if call && c.loop_mix {
                            ui.label("Clear empties the deck. The loop stays connected, so new layers will go to Call.");
                        } else if call {
                            ui.label(if self.hub.vocoded().is_some(){"For a stronger synth sound, try Machine and Synth only."}
                            else{"Use headphones. Wait for GO, then speak. The check adjusts your dry mic level and leaves the call muted."});
                        } else {
                            ui.label(if self.hub.call_private(){"Call is muted. Check the two meters before starting."}else{"Use Private call check to mute Call before speaking."});
                        }
                        ui.add_space(6.);
                        for (role,label) in [(Input::Mic,"Microphone"),(Input::Synth,"Synth audio input")]{
                            let input=self.hub.input(role);
                            if let Some(i)=input.filter(|i|i.is_live()){
                                ui.colored_label(VFD_CYAN,format!("{label} · {} · input {}",i.device,i.channel+1));
                                if !call{
                                    if let Some(db)=i.level_reading(0.15).filter(|v|v.is_finite()){
                                        ui.add(egui::ProgressBar::new(((db+72.)/72.).clamp(0.,1.)).text(format!("{db:.0} dBFS")));
                                    }else{ui.small("Waiting for a level…");}
                                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                                }
                            }else{ui.colored_label(WARN_ORANGE,format!("{label} unavailable · check Settings"));}
                        }
                        ui.separator();
                        if !call && (self.stage_switch.mode() == super::stage_switch::StageMode::Off || self.stage_switch.analog_selected()) {
                            choosing_analog = !self.stage_switch.analog_selected();
                            close |= self.analog_speech_controls(ui);
                            ui.separator();
                        }
                        if self.stage_switch.mode() == super::stage_switch::StageMode::Vocoder
                            && self.stage_switch.run().is_some() && self.hub.vocoded().is_some()
                        {
                            use ps3300_core::settings::VocoderCharacter;
                            let current = self.stage_switch.voice_set();
                            ui.horizontal_wrapped(|ui| {
                                ui.label("Stage voice");
                                for character in [VocoderCharacter::Clear, VocoderCharacter::Machine,
                                    VocoderCharacter::Choir, VocoderCharacter::Whisper] {
                                    let mix = character.mix();
                                    if ui.selectable_label(current == mix, character.label())
                                        .on_hover_text(format!("{}. Updates the saved Stage voice.", character.hint()))
                                        .clicked() && current != mix
                                    {
                                        self.stage_switch.blend = None;
                                        self.stage_switch.set_voice(mix);
                                    }
                                }
                            });
                        }
                        if (call && !c.loop_mix) || self.hub.voice_blend().is_some() {
                            self.voice_blend_control(ui);
                        }
                        if call{
                            if !c.private || !c.live || c.inputs_changed || c.problem.is_some() {
                                let (sending,text)=Start::call_state(&c);
                                ui.colored_label(if sending{VFD_CYAN}else{WARN_ORANGE},text);
                            }
                            if c.on{
                                if let Some(t) = &c.vocoder_timing {
                                    ui.label(format!("Vocoder to Call   ·   {:.0}% output   ·   {} mic gaps   ·   {} output gaps",c.level*100.,t.mic_underruns,c.underruns));
                                } else {
                                    let mic = c.direct_mic_gain.map_or_else(|| "No separate mic".to_string(), |gain| format!("Direct mic {:.0}%", gain * 100.));
                                    ui.label(format!("Output {:.0}%   ·   {mic}   ·   {} gaps",c.level*100.,c.underruns));
                                }
                                for warning in [c.voice_note.as_ref().filter(|_| c.vocoder_timing.is_none()),c.loop_note.as_ref()].into_iter().flatten(){ui.colored_label(WARN_ORANGE,warning);}
                            }
                            if c.live && c.on && c.problem.is_none() {
                                let db = c.mix_peak_dbfs;
                                let label = if c.private || c.last_buffer_muted { "Mix before mute" } else { "Call mix" };
                                ui.add(egui::ProgressBar::new(((db + 65.) / 65.).clamp(0., 1.))
                                    .text(format!("{label}   {db:.0} dBFS")));
                                ui.ctx().request_repaint_after(Duration::from_millis(45));
                            }
                            self.sound_check(ui,&c);
                            ui.separator();
                            if !c.loop_mix {
                                ui.label("Choose PS-3300 Call as the Zoom microphone. Check the sound before joining. Vocoder on Stage uses its own speech mix.");
                            }
                            if ui.button("Open Call output").clicked(){crate::settings_ui::ask_for_call(ctx);close=true;}
                        }else{
                            ui.label("For a computer mix, choose Vocoder on Stage. Consonants blends in the high sounds from your mic.");
                            for (name,help) in [("Vocoder","Clear speech with the synth carrying your voice."),("Sing","Follow your sung pitch with harmonies."),("Talkbox","Shape the analog resonators with your vowels."),("Robot","Turn your voice into a machine character.")]{ui.horizontal_wrapped(|ui|{ui.colored_label(KORG_ORANGE,name);ui.label(help);});}
                        }
                        if ui.button("Open Talk / Stage").clicked(){self.stage=true;close=true;}
                        ui.small("The Stage voice effects are optional.");
                        if !call {
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Match a WAV's tone").clicked() {
                                    self.open_goal(Goal::Recording);
                                    close = true;
                                }
                                ui.small("Find a Sound analyzes the file without playing it.");
                            });
                        }
                    }
                    Task::Agent=>{
                        ui.heading("Work with a music assistant");
                        if self.http_ok{
                            let url=format!("http://127.0.0.1:{}/mcp",self.http_port);
                            ui.colored_label(VFD_CYAN,"Local MCP server available");
                            ui.label("Use this address with a compatible MCP client running on this Mac. Remote clients cannot reach this local address directly.");
                            if ui.button("Find a Sound").clicked(){self.open_goal(Goal::Describe);close=true;}
                            ui.small("Choose Ask via MCP, then Invite reply. Paste the brief into your client. Review the proposed controls here before you apply them.");
                            ui.horizontal_wrapped(|ui|{
                                ui.monospace(&url);
                                if ui.button("Copy address").clicked(){ctx.copy_text(url);self.start.notice="Local address copied.".into();}
                            });
                            ui.separator();
                            ui.label("Copy a starting request into your connected assistant.");
                            for (label,prompt) in [("Explore my sound","Read my PS-3300 status and explain which panels are active. Suggest three ways to make the current sound more expressive. Preview only, without playing or changing controls."),("Design a performance","Inspect my live patch. Propose a three-panel performance that responds to my playing. Show me the motion and how it returns to the starting sound before playing anything. Keep stored programs untouched."),("Check my call setup","Check my audio inputs and call output status for clear Vocoder speech. Explain the next step without changing routing, starting playback or recording.")]{if ui.button(label).clicked(){ctx.copy_text(prompt.into());self.start.notice="Request copied. Paste it into your assistant.".into();}}
                            ui.small("Copying a request does not send it. Robot on Stage is a voice effect.");
                        }else{ui.colored_label(WARN_ORANGE,"Local server unavailable. Check the assistant port in Settings.");}
                    }
                }
                if !self.start.notice.is_empty(){ui.colored_label(VFD_CYAN,&self.start.notice);}
                ctx.request_repaint_after(Duration::from_millis(350));
            });
        self.start.open = open && !close;
        // The active run owns its choice. A later visit always needs a fresh opt-in.
        if (!self.start.open || !choosing_analog) && self.start.articulation == super::stage_switch::Articulation::StrongerSpeech {
            self.start.articulation = super::stage_switch::Articulation::QuickSpeech;
        }
        if !self.start.open || self.start.task != Task::Call {
            self.start.check = Default::default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Start, Task};
    #[test]
    fn five_workflows_keep_calls_and_agent_setup_reachable() {
        assert!(Task::default() == Task::Create);
        assert!(Task::Call.group() == Task::Voice && Task::Agent.group() == Task::Create);
        assert!(Task::Sentence.group() == Task::Voice);
        for (t, _) in Task::TABS {
            assert!(t.group() == t);
        }
    }

    #[test]
    fn voice_and_call_shortcuts_always_open_the_requested_task() {
        let mut start = Start::default();
        start.show_muted();
        assert!(start.open && start.task == super::Task::Call);
        start.show_voice();
        assert!(start.open && start.task == super::Task::Voice);
        start.show_sentence();
        assert!(start.open && start.task == super::Task::Sentence);
    }
    #[test]
    fn call_guide_requires_live_unmuted_output_and_never_claims_a_meeting_is_connected() {
        use ps3300_audio::call::CallStatus;
        let ready = CallStatus {
            on: true, live: true, device: Some("PS-3300 Call".into()), level: 0.4, ..Default::default()
        };
        for c in [
            CallStatus { on: false, ..ready.clone() },
            CallStatus { live: false, ..ready.clone() },
            CallStatus { device: None, ..ready.clone() },
            CallStatus { level: 0., ..ready.clone() },
            CallStatus { problem: Some("lost".into()), ..ready.clone() },
            CallStatus { private: true, ..ready.clone() },
            CallStatus { inputs_changed: true, ..ready.clone() },
            CallStatus { last_buffer_muted: true, ..ready.clone() },
        ] {
            assert!(!Start::call_state(&c).0);
        }
        let waiting = CallStatus { mic_waiting: true, ..ready.clone() };
        assert!(Start::call_state(&waiting).1.contains("direct mic waiting"));
        assert_eq!(Start::call_state(&ready), (true, "Call output open · PS-3300 Call".into()));
    }
}
