//! Keep this performance, and open it again (`ps3300_core::performance`): a block in the Start window,
//! under Play.
//!
//! Opening one puts its sound on the synth and starts what plays it, which stays silent until a key
//! is pressed or Hear it is clicked. The run is this block's own, beside the Stage switch's. It ends
//! at Stop, at a PANIC, at the end the policy itself has, when a Stage mode, a scene or another
//! performance is chosen, and when the window closes. A closed Start window leaves it playing.

use super::keep::let_go;
use super::*;
use ps3300_core::keep::Pin;
use ps3300_core::performance::{Assigned, CALL_OPENED, Listed, TELL_CENTS, Tuning};
use ps3300_core::phrase::PhraseMove;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::performance_tools::{Look, PlayedLast};

/// How long the window waits, as it closes, opens a performance or starts the movement of a change,
/// for a run to put its knobs back.
pub(super) const CLOSE_WAIT: Duration = Duration::from_secs(2);

/// What a file or a run says it plays, a Stage mode by the name on its button.
fn in_words(says: &str) -> &str {
    stage_switch::StageMode::named(says).map_or(says, |mode| mode.label())
}

/// Wait until what was stopped is over and its knobs are back. `Err` says what still plays or
/// records after [`CLOSE_WAIT`].
pub(super) fn until_free(server: &Ps3300McpServer) -> Result<(), String> {
    let until = Instant::now() + CLOSE_WAIT;
    while let Err(why) = server.synth_is_free() {
        if Instant::now() >= until {
            return Err(why);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Performances {
    /// The name being typed.
    name: String,
    /// Keep the sound without what plays it.
    sound_only: bool,
    /// Those in the folder, read when the block is first drawn and after each keep.
    listed: Option<Vec<Listed>>,
    /// The one chosen last, with what it asks for.
    chosen: Option<(String, Look)>,
    /// It waits for the person to say which tuning.
    choosing: bool,
    /// The run that plays it.
    pub(super) run: Option<String>,
    /// Stop was pressed. Its sentence is silent, and the run ends once no key is down.
    rests: bool,
    /// The keys pressed on screen that are down in that run.
    keys: Vec<u8>,
    /// What the last press came to, and whether it was refused.
    said: Option<(String, bool)>,
    /// What the person keeps that Open was refused for: letting go of it is all it takes.
    let_go: Vec<Pin>,
    /// It was refused for an open Call, which a button here mutes.
    mute_call: bool,
}

/// What was pressed in a frame.
enum Press {
    Keep,
    Look(String),
    Open(Tuning),
    Export(String),
    Hear,
    Stop,
    StopNow,
    LetGo(Vec<Pin>),
    MuteCall,
}

impl Performances {
    /// The keys pressed on screen play what was opened, as the synth's own do. False when nothing
    /// that was opened runs, and they play the patch.
    pub(super) fn play_keys(&mut self, keys: &[u8], server: Option<&Ps3300McpServer>) -> bool {
        let Some((run, server)) = self.run.as_ref().zip(server) else { return false };
        if keys.is_empty() && self.keys.is_empty() {
            return true;
        }
        let plays = server.window_policy_keys(run, keys);
        self.keys = if plays { keys.to_vec() } else { Vec::new() };
        plays
    }

    /// The name of what was opened last. A movement that a change brought has none.
    pub(super) fn opened(&self) -> Option<&str> {
        self.chosen.as_ref().map(|(name, _)| name.as_str())
    }

    /// What was opened only waits for the keys to be up, by its own Stop or by Call. The page has Stop now
    /// in Stop's place then.
    pub(super) fn ends(&self, server: Option<&Ps3300McpServer>) -> bool {
        self.run.is_some() && (self.rests || server.is_some_and(|s| stage_switch::call_now(s) == stage_switch::Call::EndsIt))
    }

    /// The keys what was opened plays, for a keyboard drawn on screen.
    pub(super) fn keys_on_screen(&self) -> &[u8] {
        &self.keys
    }

    /// `run` plays the movement a change brought (`change_strip`), and nothing that was opened.
    pub(super) fn follow(&mut self, run: String) {
        let (name, listed) = (std::mem::take(&mut self.name), self.listed.take());
        *self = Self { name, sound_only: self.sound_only, listed, run: Some(run), ..Self::default() };
    }

    /// Stop the run at once, for `why`.
    pub(super) fn end(&mut self, server: Option<&Ps3300McpServer>, why: &str) {
        if let Some((run, server)) = self.run.as_ref().zip(server) {
            server.stop_window_policy(run, why);
        }
    }

    /// The window closes: the run ends and puts its knobs back.
    pub(super) fn close(&mut self, server: Option<&Ps3300McpServer>) {
        self.end(server, "the window closed");
        let until = Instant::now() + CLOSE_WAIT;
        while self.runs(server) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether the run still goes. One that ended by itself says why.
    fn runs(&mut self, server: Option<&Ps3300McpServer>) -> bool {
        let Some((run, server)) = self.run.as_ref().zip(server) else { return false };
        let Some(why) = server.window_policy_ended(run) else { return true };
        (self.run, self.keys) = (None, Vec::new());
        // Stop here leaves the opened sound on the synth. On Saved speech it brings the player's back.
        let call = why.ends_with(CALL_OPENED);
        let said = if std::mem::take(&mut self.rests) {
            "Stopped. The sound you opened is still on the synth. Undo brings back the one from before.".into()
        } else if call {
            self.mute_call = !server.hub().call_private();
            format!("It stopped: {CALL_OPENED}. Mute Call, then press Open again.")
        } else {
            format!("It stopped: {}", why.strip_prefix("the policy stopped: ").unwrap_or(&why))
        };
        // The change strip speaks for a movement.
        if self.chosen.is_some() {
            self.said = Some((said, call));
        }
        false
    }
}

impl Ps3300App {
    pub(super) fn performances_block(&mut self, ui: &mut Ui) {
        let (Some(server), p) = (&self.guard_server, &mut self.performances) else { return };
        let Some(store) = server.performance_store() else { return };
        let mut press = None;
        ui.strong("Keep it, and open it another day");
        match server.played_last() {
            Some(PlayedLast { says, plays, temporary }) => {
                ui.label(match temporary {
                    Some(mode) => format!("{mode} is temporary and cannot be kept. Tick the box to keep the knobs and the cords without it."),
                    None if plays => format!("Keeps every knob, the cords, and what the keys play: “{}”.", in_words(&says)),
                    None => format!("Keeps every knob, the cords, and what played last: “{}”.", in_words(&says)),
                });
                ui.checkbox(&mut p.sound_only, "Only the knobs and the cords");
            }
            None => _ = ui.label("Keeps every knob and the cords. Play a sentence first, and it is kept too."),
        }
        ui.horizontal(|ui| {
            let name = ui.add(egui::TextEdit::singleline(&mut p.name).hint_text("Give it a name").desired_width(180.));
            let entered = name.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            let named = !p.name.trim().is_empty();
            if ui.add_enabled(named, egui::Button::new("Keep this performance")).clicked() || (entered && named) {
                press = Some(Press::Keep);
            }
        });
        let listed = p.listed.get_or_insert_with(|| store.listed());
        if !listed.is_empty() {
            ui.add_space(6.);
            ui.strong("Kept performances");
            egui::ScrollArea::vertical().id_salt("kept performances").max_height(110.).show(ui, |ui| {
                for one in listed.iter() {
                    ui.horizontal(|ui| match &one.kept {
                        Ok((_, says)) => {
                            if ui.button("Open").on_hover_text(format!("Open {}", one.name)).clicked() {
                                press = Some(Press::Look(one.name.clone()));
                            }
                            if ui.button("Export").on_hover_text("Write a MIDI file, and a text file that says how to set the synth").clicked() {
                                press = Some(Press::Export(one.name.clone()));
                            }
                            ui.colored_label(VFD_CYAN, &one.name);
                            ui.add(egui::Label::new(in_words(says)).truncate());
                        }
                        Err(why) => {
                            ui.colored_label(WARN_ORANGE, &one.name);
                            ui.add(egui::Label::new(why).truncate()).on_hover_text(why);
                        }
                    });
                }
            });
        }
        let runs = p.runs(Some(server));
        let call = stage_switch::call_now(server);
        if let Some((name, look)) = &p.chosen {
            ui.add_space(6.);
            for m in &look.missing {
                ui.colored_label(WARN_ORANGE, &m.says);
                ui.label(&m.to_do);
            }
            if p.choosing {
                ui.horizontal(|ui| {
                    for (label, tuning) in [("Fitted to today", Tuning::Fitted), ("As saved", Tuning::AsSaved)] {
                        if ui.button(label).clicked() {
                            press = Some(Press::Open(tuning));
                        }
                    }
                });
            } else if runs && p.ends(Some(server)) {
                let key_down = !p.keys.is_empty() || !server.engine().status().keyboard_notes_seen.held.is_empty();
                ui.horizontal_wrapped(|ui| {
                    let (says, color) = saved_speech::finishing(key_down, call);
                    ui.colored_label(color, says);
                    if ui.button("Stop now").on_hover_text("End it with the key still down. The sound you opened then plays on that key").clicked() {
                        press = Some(Press::StopNow);
                    }
                });
            } else if runs {
                ui.horizontal(|ui| {
                    ui.colored_label(VFD_CYAN, format!("{name} is open. Press a key."));
                    if look.performance.policy.as_ref().is_some_and(|p| p.phrase.is_some()) && ui.button("Hear it").clicked() {
                        press = Some(Press::Hear);
                    }
                    if ui.button("Stop").clicked() {
                        press = Some(Press::Stop);
                    }
                });
            }
        }
        if let Some((said, refused)) = &p.said {
            ui.colored_label(if *refused { WARN_ORANGE } else { VFD_CYAN }, said);
        }
        if !p.let_go.is_empty() && let_go::button(ui, &p.let_go) {
            press = Some(Press::LetGo(p.let_go.clone()));
        }
        if p.mute_call && ui.button("Mute Call").clicked() {
            press = Some(Press::MuteCall);
        }
        ui.separator();
        if let Some(press) = press {
            self.performance_pressed(press);
        }
    }

    fn performance_pressed(&mut self, press: Press) {
        self.performances.let_go.clear();
        self.performances.mute_call = false;
        let said = match press {
            Press::Keep => self.keep_this().map(|name| {
                self.performances.name.clear();
                // The box is for this keep: left ticked, it would drop the next sentence unsaid.
                self.performances.sound_only = false;
                Some(format!("Kept as {name}. It is here after you quit."))
            }),
            Press::Look(name) => self.look_at(name),
            Press::Open(tuning) => self.open_it(tuning),
            Press::Export(name) => self.with_server(|s| s.export_performance(&name)).map(|out| {
                let midi = out.midi.map_or_else(|| "No MIDI file: it follows a voice".into(), |m| m.display().to_string());
                Some(format!("Wrote {}\n{midi}", out.settings.display()))
            }),
            Press::Hear => self.performance_run(|s, run| s.move_window_phrase(run, PhraseMove { say: true, ..Default::default() })).map(|()| None),
            Press::Stop => self.performance_run(|s, run| s.rest_window_policy(run, "Stop was pressed").then_some(()).ok_or("it has stopped".into())).map(|()| {
                self.performances.rests = true;
                None
            }),
            Press::StopNow => {
                self.performances.end(self.guard_server.as_ref(), "Stop now was pressed with a key down");
                Ok(None)
            }
            Press::LetGo(pins) => {
                self.let_go_of(&pins);
                Ok(Some("Press Open again.".into()))
            }
            Press::MuteCall => Ok(Some(match self.mute_call() {
                Ok(()) => "Call is muted. Press Open again.".into(),
                Err(why) => format!("{why} Press Open again."),
            })),
        };
        self.performances.said = match said {
            Ok(said) => said.map(|s| (s, false)),
            Err(why) => {
                self.refuse(why.clone());
                Some((why, true))
            }
        };
    }

    fn with_server<T>(&self, what: impl FnOnce(&Ps3300McpServer) -> Result<T, String>) -> Result<T, String> {
        self.guard_server.as_ref().ok_or("this window keeps no files".into()).and_then(what)
    }

    fn performance_run(&self, what: impl FnOnce(&Ps3300McpServer, &str) -> Result<(), String>) -> Result<(), String> {
        let run = self.performances.run.as_ref().ok_or("nothing that was kept is playing")?;
        self.with_server(|s| what(s, run))
    }

    fn keep_this(&mut self) -> Result<String, String> {
        // Off and False Witness have no name a file knows, and analog speech is not the Voice mode it
        // is chosen under.
        let mode = self.stage_switch.mode().name();
        let known = !self.stage_switch.analog_selected() && ps3300_core::policy::stage_mode(mode, 0.0, ps3300_core::settings::Singing::default()).is_some();
        let assigned = Assigned { stage_mode: known.then(|| mode.to_owned()), bindings: self.scenes.bindings() };
        if let Some((run, dials)) = self.stage_switch.sentence_at_its_dials() {
            self.with_server(|s| {
                s.sentence_dials_stand(&run, &dials);
                Ok(())
            })?;
        }
        let kept = self.with_server(|s| s.keep_performance(&self.performances.name, assigned, self.performances.sound_only))?;
        self.performances.listed = None;
        Ok(kept)
    }

    /// `name` as it stands here, refused where it could not be opened once the synth is free, and
    /// where the person keeps what its sentence has to change. Asked before anything ends for it, so
    /// after a refusal what plays goes on.
    fn could_open(&mut self, name: &str) -> Result<Look, String> {
        let look = self.with_server(|s| Ok(s.could_open_performance(name)))?.map_err(|no| {
            self.performances.mute_call = no.mute_call;
            no.why
        })?;
        if let Some(policy) = look.performance.plays()? {
            // Open lays the whole of its sound first, over what is kept too.
            self.stage_switch.free_to_move(&policy, &look.performance.patch).map_err(|no| {
                self.performances.let_go = no.let_go;
                no.why
            })?;
        }
        Ok(look)
    }

    /// The first press of Open. With another tuning since, the person chooses which first.
    fn look_at(&mut self, name: String) -> Result<Option<String>, String> {
        let look = self.could_open(&name)?;
        let choose = look.apart_cents().is_some_and(|c| c >= TELL_CENTS);
        (self.performances.chosen, self.performances.choosing) = (Some((name, look)), choose);
        if choose {
            // The one before it has no Stop on screen while this one is asked about.
            self.performances.end(self.guard_server.as_ref(), "another performance was chosen");
            return Ok(None);
        }
        self.open_it(Tuning::AsSaved)
    }

    /// What plays now ends, and its knobs go back before the next sound is laid: an agent's run with
    /// its control, then this window's own and a Stage mode.
    fn make_room(&mut self) -> Result<(), String> {
        self.take_control("a kept performance");
        if self.stage_switch.mode() != stage_switch::StageMode::Off {
            self.set_stage_by_hand(stage_switch::StageMode::Off);
        }
        // A sentence of the Stage switch ends once no key is down, which can take the hand that opens this.
        if self.stage_switch.sentence_stands() == (stage_switch::Stands::Rests { keys: true }) {
            return Err("Lift your hands from the keys, then press Open again.".into());
        }
        self.performances.end(self.guard_server.as_ref(), "another performance was opened");
        self.with_server(until_free).map_err(|why| {
            tracing::warn!("a kept performance was not opened: {why}");
            "Something else still plays or records. Wait until it is over, or press PANIC, and then press Open again"
        })?;
        self.performances.runs(self.guard_server.as_ref());
        Ok(())
    }

    fn open_it(&mut self, tuning: Tuning) -> Result<Option<String>, String> {
        let name = self.performances.chosen.as_ref().map(|(name, _)| name.clone()).ok_or("choose a performance first")?;
        let rt = self.recorder.runtime_handle().ok_or("this window cannot play a performance")?;
        // Asked again here, since the person may have answered about the tuning much later.
        self.could_open(&name)?;
        self.make_room()?;
        let opened = {
            let _entered = rt.enter();
            self.with_server(|s| s.open_performance(&name, tuning, Duration::ZERO))
        }?;
        let p = &mut self.performances;
        (p.run, p.choosing) = (opened.job_id, false);
        self.stage_switch.opened = p.run.clone();
        if let Some((_, look)) = &mut p.chosen {
            look.missing = opened.missing;
        }
        self.notify(format!("{name} is open"));
        let fitted = if tuning == Tuning::Fitted { " Its pitch knobs are fitted to today." } else { "" };
        Ok(match self.performances.run {
            None => Some(format!("{name} is on the synth. Press a key.{fitted}")),
            Some(_) => (!fitted.is_empty()).then(|| fitted.trim().to_owned()),
        })
    }
}

#[cfg(test)]
mod window_tests;
