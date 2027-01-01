//! What the player turned on the synth while a sentence played: "Keep that part" makes it a sentence
//! of its own, and "Back to the sound as it was" takes the turns off the one that plays. The rules are
//! `ps3300_core::phrase::Turned`'s, and an agent's keep tool saves the same copy. It is drawn in the
//! Keep window and on the page Play from the keys, where the sentence was started.

use eframe::egui::{Button, RichText, TextEdit, Ui};
use ps3300_core::phrase::{NAME_MAX, Turned, by_hand};

use super::super::Ps3300App;
use crate::widgets::SILK_SOFT;

/// Room for the copy's name, points.
const NAME_WIDTH: f32 = 160.0;

/// The sentence turned, the name its copy gets, and how many knobs were on the list when it was drawn last.
#[derive(Default)]
pub(super) struct Part {
    of: String,
    name: String,
    knobs: usize,
}

/// Where the hand left it, as the knob on the synth shows it. How far that moves the sentence is
/// counted from the middle of what the sentence does there, which no dial shows.
fn in_words(t: &Turned) -> String {
    format!("{}: you left it at {:.1}", t.control, t.left_at)
}

impl Ps3300App {
    /// Drawn once a knob was turned on the sentence that plays, or played last.
    pub(in crate::app) fn turned_block(&mut self, ui: &mut Ui) {
        let Some(server) = self.guard_server.clone() else { return };
        let Some((sentence, turned)) = server.turned_phrase() else {
            self.keep.part.knobs = 0;
            return;
        };
        if self.keep.part.of != sentence {
            self.keep.part = Part { name: by_hand(&sentence), of: sentence.clone(), knobs: 0 };
        }
        ui.label(format!("You turned this on the synth under {sentence}:"));
        ui.horizontal_wrapped(|ui| turned.iter().for_each(|t| drop(ui.small(in_words(t)))));
        let plays = self.engine.policy_status().is_some_and(|p| p.phrase.is_some());
        let row = ui.horizontal_wrapped(|ui| {
            ui.add(TextEdit::singleline(&mut self.keep.part.name).desired_width(NAME_WIDTH).char_limit(NAME_MAX).hint_text("Its new name"));
            let keep = ui.button("Keep that part").on_hover_text("Saves it as a new sentence that plays from a key by itself. The first one stays as it is").clicked();
            (keep, ui.add_enabled(plays, Button::new("Back to the sound as it was")).on_hover_text("Forgets the knobs you turned").clicked())
        });
        // Under the page's dials it can lie past the edge, and the hand is on the synth and not on the mouse.
        if std::mem::replace(&mut self.keep.part.knobs, turned.len()) < turned.len() && plays {
            row.response.scroll_to_me(None);
        }
        let (keep, back) = row.inner;
        if keep {
            let name = self.keep.part.name.trim().to_owned();
            match server.keep_turned_phrase(&name) {
                Ok((got, _)) => self.notify(format!("Kept as {got}. It is under Play from the keys.")),
                Err(e) => self.refuse(format!("Not kept: {e}")),
            }
        }
        if back && server.sentence_as_it_was() {
            tracing::info!("the window put {sentence} back to the sound as it was");
        }
        ui.small(RichText::new("When the sentence stops, your own sound comes back.").color(SILK_SOFT));
        ui.separator();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    use eframe::egui;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ps3300_audio::{AudioHub, Role};
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_mcp::Ps3300McpServer;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};

    use super::*;
    use crate::app::stage::tests::window::feed;

    type Window = Harness<'static, Ps3300App>;

    fn until(h: &mut Window, what: &str, done: impl Fn(&Window) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(h) {
            let app = h.state();
            assert!(Instant::now() < end, "never: {what}: {:?}, {:?}, {:?}", app.stage_switch.problem(), app.engine.policy_status(), app.notice_log);
            h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn click(h: &mut Window, label: &str) {
        h.run_steps(4);
        h.get_by_label(label).click();
        h.run_steps(4);
    }

    fn picture(h: &mut Window, name: &str) {
        if let Ok(to) = std::env::var("KEEP_PICTURES") {
            h.run_steps(4);
            h.render().unwrap().save(PathBuf::from(to).join(format!("{name}.png"))).unwrap();
        }
    }

    /// A sentence started from its page, a resonator turned on the synth, and the page itself
    /// says where the hand left it and keeps it. The Keep window does the same, under the next free
    /// name, and takes it back. With no knob turned the block is on neither.
    #[test]
    fn a_turned_knob_is_kept_on_the_page_and_taken_back_in_the_keep_window() {
        for (name, [w, height]) in [("turned", crate::app::DEFAULT_WINDOW), ("turned_min", crate::app::MIN_WINDOW)] {
            let dir = std::env::temp_dir().join(format!("ps3300-window-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&Default::default()));
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, ..Default::default() });
            let library = || PresetLibrary::new(dir.join("presets"));
            // The page starts a sentence only with Call muted and the synth input heard.
            let hub = Arc::new(AudioHub::new());
            hub.set_call_private(true);
            let _return = feed(&hub, Role::Synth, vec![0.03125; 480], 48_000, Arc::new(AtomicBool::new(true)));
            let server = Ps3300McpServer::with_hub(Some(&dir), engine.clone(), library(), hub).window_session();
            let (e, lib, s) = (engine.clone(), library(), server.clone());
            let mut h: Window = Harness::builder().with_size((w, height)).build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(s));
            until(&mut h, "the synth is read", |_| engine.status().mode_detected && engine.has_edit_buffer());
            let reso = || engine.live_patch().get(CcTarget::Panel(0), panel::RESO_1);
            let was = reso();
            for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
                click(&mut h, label);
            }
            let says = |playing: bool| engine.policy_status().and_then(|p| p.phrase).is_some_and(|p| p.playing == playing);
            until(&mut h, "it says itself once", |_| says(true));
            until(&mut h, "it waits for a key", |_| says(false));
            assert!(h.query_by_label("Keep that part").is_none());
            synth.play_key(60, true);
            until(&mut h, "it is said on the key", |_| says(true));
            for v in 60..=100u8 {
                synth.send_cc(0, panel::RESO_1, v);
                std::thread::sleep(Duration::from_millis(10));
            }
            // 100 of 127 on a dial of 0 to 10.
            let left_at = "LEFT RESONATOR 1: you left it at 7.9";
            until(&mut h, "the page says where the knob was left", |h| h.query_by_label(left_at).is_some());
            until(&mut h, "the whole of the button is in view", |h| {
                let page = h.get_by_role_and_label(egui::accesskit::Role::Window, "Start here").rect();
                page.contains_rect(h.get_by_label("Keep that part").rect())
            });
            picture(&mut h, &format!("{name}_page"));
            // A name it cannot be kept under is said to the person.
            h.state_mut().keep.part.name = " ".into();
            click(&mut h, "Keep that part");
            let said = h.state().refusal.clone();
            assert!(said.as_deref().is_some_and(|s| s.starts_with("Not kept: ")), "{name}: {said:?}");
            h.state_mut().keep.part.name = "Black cat by hand".into();
            click(&mut h, "Keep that part");
            let log = &h.state().notice_log;
            assert!(log.iter().any(|n| n.text.ends_with("Kept as Black cat by hand. It is under Play from the keys.") && !n.refused), "{name}: {log:?}");

            h.state_mut().start.open = false;
            h.state_mut().keep.open = true;
            until(&mut h, "the Keep window says it too", |h| h.query_by_label(left_at).is_some());
            picture(&mut h, name);
            click(&mut h, "Keep that part");
            for kept in ["Black cat by hand", "Black cat by hand 2"] {
                assert!(server.phrases().unwrap().has(kept), "{kept}");
            }
            click(&mut h, "Back to the sound as it was");
            until(&mut h, "the block is gone", |h| h.query_by_label("Keep that part").is_none());
            h.state_mut().keep.open = false;
            h.state_mut().start.open = true;
            synth.play_key(60, false);
            until(&mut h, "it is silent", |_| says(false));
            // The page reads its folder again once a second. The two copies make its list a row
            // higher and move Stop down, and in the middle of a press that press goes beside it.
            until(&mut h, "the page lists both copies", |h| h.query_by_label("Black cat by hand 2").is_some());
            click(&mut h, "Stop");
            until(&mut h, "its run is over", |_| engine.policy_status().is_none());
            until(&mut h, "the knob is where the player's sound had it", |_| reso() == was);
            let _ = engine.panic_confirmed(Duration::from_secs(2));
            engine.shutdown();
            drop(h);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
