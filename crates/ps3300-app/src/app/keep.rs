//! The Keep window, opened from Macros: what stays as it is while an assistant, a mode or Find a
//! Sound changes the rest, one button that takes back only what the assistant changed, and a
//! movement shown on the synth's own knobs. The rules are `ps3300_core::keep`'s and
//! `ps3300_core::demonstrate`'s, the same ones an agent's keep tool uses.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, RichText, Ui, Vec2};
use ps3300_core::cc::PANEL_NAMES;
use ps3300_core::demonstrate::MAX_MS;
use ps3300_core::keep::Pin;

use super::{Ps3300App, VIEW_ORDER};
use crate::widgets::SILK_SOFT;

pub(super) mod let_go;
mod shown;
mod turned;

/// What the window holds of its own: everything kept is in the engine.
#[derive(Default)]
pub(super) struct Keep {
    pub(super) open: bool,
    /// The last movement shown, until the next one.
    shown: Option<shown::Watched>,
    /// What the window has said a running mode leaves as it is ([`Ps3300App::say_what_stays`]).
    stays: Vec<String>,
    part: turned::Part,
}

/// The attack of each panel, which the window keeps together.
const ATTACKS: [Pin; 3] = [Pin::Attack(0), Pin::Attack(1), Pin::Attack(2)];

/// What Watch me says once it has all it keeps ([`MAX_MS`]).
const FULL: &str = "That is 60 s, as long as it can learn. What you turn now is not kept. Press Done.";

fn kept_button(ui: &mut Ui, on: bool, label: &str, tip: &str) -> bool {
    ui.selectable_label(on, label).on_hover_text(tip).clicked()
}

impl Ps3300App {
    pub(super) fn keep_window(&mut self, ctx: &egui::Context) {
        let mut open = self.keep.open;
        let at = ctx.content_rect();
        let corner = at.right_top() + Vec2::new(-16.0, 90.0);
        // Under its title, down to the window's foot.
        let room = (at.height() - 150.0).max(200.0);
        egui::Window::new("Keep").order(VIEW_ORDER).open(&mut open).resizable(false).pivot(Align2::RIGHT_TOP).default_pos(corner).default_width(300.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(room).show(ui, |ui| {
                self.turned_block(ui);
                self.kept_block(ui);
                ui.separator();
                self.assistant_block(ui);
                ui.separator();
                self.watch_block(ui);
            });
        });
        self.keep.open = open;
    }

    /// Say once, when a mode, a gesture or a file first asks for a part that is kept, that it stays.
    /// Without this a mode plays with that part standing still and only the log says why.
    pub(super) fn say_what_stays(&mut self) {
        let stays = self.engine.read(|s| s.hands.kept_from_the_job());
        if stays == self.keep.stays {
            return;
        }
        if stays.iter().any(|name| !self.keep.stays.contains(name)) {
            // The name comes early: the toolbar cuts a notice after about 23 characters.
            self.say(format!("Still keeping {}. What plays leaves it as it is", stays.join(", ")), false);
        }
        self.keep.stays = stays;
    }

    fn kept_block(&mut self, ui: &mut Ui) {
        ui.label("Like a part of this sound? Keep it. The assistant, a mode, a gesture and Find a Sound then change only the rest.");
        let pins = self.engine.read(|s| s.hands.pins().to_vec());
        let attack = ATTACKS.iter().all(|p| pins.contains(p));
        if kept_button(ui, attack, "Keep this attack", "How the sound starts: attack, decay and expand on all three panels") {
            self.keep_or_let_go(&ATTACKS, !attack, "the attack");
        }
        ui.horizontal(|ui| {
            for (i, name) in PANEL_NAMES.into_iter().enumerate() {
                let pin = Pin::Panel(i as u8);
                let on = pins.contains(&pin);
                if kept_button(ui, on, &format!("Keep {name}"), &format!("Every knob and switch of the {name} panel")) {
                    self.keep_or_let_go(&[pin], !on, name);
                }
            }
        });
        // What an assistant was asked to keep has no button above.
        let has_button = |p: &Pin| matches!(p, Pin::Panel(_)) || (attack && ATTACKS.contains(p));
        for pin in pins.into_iter().filter(|p| !has_button(p)) {
            ui.horizontal(|ui| {
                let name = plain(&pin.name());
                ui.label(format!("Also kept: {name}"));
                if ui.small_button("Let go").clicked() {
                    self.keep_or_let_go(&[pin], false, &name);
                }
            });
        }
        ui.small(RichText::new("You still move what you keep: with your hand, a preset or a scene you load, Undo and the XY pad.").color(SILK_SOFT));
    }

    /// Keep `pins`, or let them go. It moves nothing, so an assistant at work goes on beside it, and
    /// what a mode has somewhere else goes back to the player's own value as the mode stops.
    fn keep_or_let_go(&mut self, pins: &[Pin], keep: bool, name: &str) {
        self.engine.write(|s| {
            for &pin in pins {
                if keep {
                    s.keep(pin);
                } else {
                    s.hands.let_go(pin);
                }
            }
        });
        tracing::info!("the window {} {name}", if keep { "keeps" } else { "lets go of" });
        self.notify(if keep { format!("Keeping {name} as it is") } else { format!("{name} may change again") });
    }

    fn assistant_block(&mut self, ui: &mut Ui) {
        let (change, comparing) = self.engine.read(|s| (s.assistants_change().map(str::to_string), s.showing_stored()));
        let undo = egui::Button::new("Undo the assistant's change");
        let tip = "Puts back the knobs and switches it moved. Leaves everything you moved since where you put it, and the sound's name and drawn cords as they are";
        if ui.add_enabled(change.is_some() && !comparing, undo).on_hover_text(tip).clicked() {
            self.undo_the_assistants_change();
        }
        ui.small(RichText::new(change.map_or_else(|| "The assistant has changed nothing that still stands.".into(), |c| format!("Its last change: {c}"))).color(SILK_SOFT));
    }

    fn undo_the_assistants_change(&mut self) {
        if self.exact_trial() {
            self.open_find();
            self.notify("Check the exact edit in Find first.");
            return;
        }
        if self.comparing() {
            return;
        }
        self.touch("Undo the assistant's change");
        let Some(back) = self.write_live(|s| self.changes.desk().undo_assistants(s)) else { return };
        let Some(back) = back else {
            self.notify("The assistant has changed nothing that still stands");
            return;
        };
        tracing::info!("the window undid the assistant's change \"{}\": {} controls put back", back.label, back.put_back.len());
        let yours = if back.stays.is_empty() { String::new() } else { format!(". Yours stayed: {}", names(back.stays.iter().map(|(n, _)| n))) };
        self.notify(format!("Took back {}: {} controls{yours}", back.label, back.put_back.len()));
    }

    fn watch_block(&mut self, ui: &mut Ui) {
        let now = Instant::now();
        if let Some((since, controls)) = self.engine.read(|s| s.watching(now)) {
            let full = since >= Duration::from_millis(MAX_MS);
            ui.label(if full { FULL } else { "Turn the knobs on the synth the way you want them to move." });
            ui.horizontal(|ui| {
                if ui.button("Done").clicked() {
                    self.keep.shown = self.engine.write(|s| s.watched()).map(Into::into);
                }
                let seconds = since.as_secs_f32().min(MAX_MS as f32 / 1000.0);
                ui.small(format!("{seconds:.0} s, {controls} control{} so far", if controls == 1 { "" } else { "s" }));
            });
            return;
        }
        if ui.button("Watch me").on_hover_text("Learns how you turn the synth's own knobs, for up to 60 s").clicked() {
            self.engine.write(|s| s.watch(now));
            self.keep.shown = None;
        }
        let Some(shown) = &mut self.keep.shown else { return };
        let Some(spec) = shown.show(ui) else { return };
        let kept: Vec<String> = self.engine.read(|s| s.hands.pins().iter().filter(|p| shown.turns(p)).map(|p| plain(&p.name())).collect());
        if kept.is_empty() {
            self.play_shown(&spec);
        } else {
            self.refuse(format!("Not played: this movement turns what you keep, {}. Let it go above, then play it back", kept.join(", ")));
        }
    }

    fn play_shown(&mut self, spec: &ps3300_core::trajectory::TrajectorySpec) {
        self.end_agents_change("Play it back");
        self.take_control("Play it back");
        match self.watch_own_trajectory(&spec.name, || self.engine.play_trajectory(spec)) {
            Ok((info, unwatched)) => {
                tracing::info!("window started trajectory {}: Play it back in Keep", info.name);
                self.mark_own_trajectory();
                let guard = unwatched.map(|why| format!(". Level guard not watching: {why}")).unwrap_or_default();
                self.notify(format!("Playing {}{guard}", info.name));
            }
            Err(e) => self.refuse(format!("Not played: {e}")),
        }
    }
}

fn names<'a>(of: impl Iterator<Item = &'a String>) -> String {
    of.map(|n| plain(n)).collect::<Vec<_>>().join(", ")
}

/// A control in the panel's own words: `panel_2.reso_1` is "CENTER RESONATOR 1". The filter's and the
/// resonators' knobs are named as [`ps3300_core::phrase::Turned`] names them.
fn plain(field: &str) -> String {
    let mut said = field.replace("mixer.", "mixer ");
    for (i, name) in PANEL_NAMES.into_iter().enumerate() {
        said = said.replace(&format!("panel_{}.", i + 1), &format!("{name} "));
    }
    for (patch, printed) in [("reso_intensity", "RESONANCE INTENSITY"), ("reso_", "RESONATOR "), ("cutoff", "CUT OFF"), ("peak", "PEAK")] {
        said = said.replace(patch, printed);
    }
    said.replace('_', " ")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::semantic::PartialSemanticPatch;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use serde_json::json;

    use super::*;

    struct Rig {
        h: Harness<'static, Ps3300App>,
        engine: Arc<Engine>,
        synth: FakeSynth,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.engine.shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        /// The window at `size` with Keep open.
        fn new(tag: &str, [w, h]: [f32; 2]) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("window-keep-{tag}"));
            std::fs::create_dir_all(&dir).unwrap();
            let synth = FakeSynth::new();
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), ..Default::default() });
            let (e, library) = (engine.clone(), PresetLibrary::new(dir.clone()));
            let h = Harness::builder().with_size((w, h)).build_eframe(move |cc| Ps3300App::new(None, cc, e, library, 3300, true));
            let mut r = Rig { h, engine, synth, dir };
            r.click("Macros");
            r.click("Keep as it is…");
            r
        }

        fn click(&mut self, label: &str) {
            self.h.run_steps(4);
            self.h.get_by_label(label).click();
            self.h.run_steps(4);
        }

        fn live(&self, p: u8, cc: u8) -> u8 {
            self.engine.live_patch().get(CcTarget::Panel(p), cc)
        }

        /// The window as a picture, for a person to look at, when `KEEP_PICTURES` names a folder.
        fn picture(&mut self, name: &str) {
            if let Ok(dir) = std::env::var("KEEP_PICTURES") {
                self.h.render().unwrap().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
            }
        }
    }

    /// What is kept with the window's buttons stays through an assistant's edit, and the button
    /// takes back that edit alone.
    #[test]
    fn the_buttons_keep_and_take_back() {
        for (size, name) in [(crate::app::DEFAULT_WINDOW, "keep"), (crate::app::MIN_WINDOW, "keep_min")] {
            let mut r = Rig::new(name, size);
            r.click("Keep this attack");
            r.click("Keep RIGHT");
            assert_eq!(r.engine.read(|s| s.hands.pins().to_vec()), [Pin::Attack(0), Pin::Attack(1), Pin::Attack(2), Pin::Panel(2)]);
            let was = r.engine.live_patch();
            let edit: PartialSemanticPatch = serde_json::from_value(json!({
                "panel_1": {"em_attack": 0.9, "cutoff": 0.1, "reso_1": 0.9}, "panel_3": {"cutoff": 0.1}
            }))
            .unwrap();
            r.engine.write(|s| s.by_assistant("an edit", |s| s.around_hands(Instant::now(), |s| drop(s.apply_semantic("Dark", &edit)))));
            assert_eq!((r.live(0, panel::EM_ATTACK), r.live(2, panel::DLPF_CUTOFF)), (was.get(CcTarget::Panel(0), panel::EM_ATTACK), was.get(CcTarget::Panel(2), panel::DLPF_CUTOFF)));
            assert_eq!(r.live(0, panel::DLPF_CUTOFF), 13);
            // The player moves one of the two since.
            r.engine.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::RESO_1, 50));
            r.h.run_steps(4);
            r.h.get_by_label("Its last change: Dark");
            r.picture(name);
            r.click("Undo the assistant's change");
            assert_eq!((r.live(0, panel::DLPF_CUTOFF), r.live(0, panel::RESO_1)), (was.get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 50));
            r.h.get_by_label("The assistant has changed nothing that still stands.");
            r.click("Keep RIGHT");
            r.click("Keep this attack");
            assert!(r.engine.read(|s| s.hands.pins().is_empty()), "pressed again lets go");
        }
    }

    /// Once the player's sound is back by Undo, the button is grey and the line under it says that
    /// nothing of the assistant's stands, also where it had written the very value the player has.
    #[test]
    fn with_the_players_sound_back_there_is_nothing_of_the_assistants_to_undo() {
        use egui_kittest::kittest::NodeT;
        for (size, name) in [(crate::app::DEFAULT_WINDOW, "given_back"), (crate::app::MIN_WINDOW, "given_back_min")] {
            let mut r = Rig::new(name, size);
            r.engine.write(|s| s.edit("mine", |hw| hw.set(CcTarget::Panel(0), panel::RESO_1, 0)));
            let mine = r.engine.live_patch();
            for (label, reso) in [("Start state", 0.9), ("Pulse take", 0.0)] {
                let edit: PartialSemanticPatch = serde_json::from_value(json!({"panel_1": {"reso_1": reso}})).unwrap();
                r.engine.write(|s| s.by_assistant("an edit", |s| drop(s.apply_semantic(label, &edit))));
            }
            r.h.run_steps(4);
            r.h.get_by_label("Its last change: Pulse take");
            r.engine.write(|s| (0..2).for_each(|_| drop(s.undo().unwrap())));
            r.h.run_steps(4);
            r.picture(name);
            assert!(r.engine.live_patch().same_sound(&mine));
            r.h.get_by_label("The assistant has changed nothing that still stands.");
            assert!(r.h.get_by_label("Undo the assistant's change").accesskit_node().is_disabled());
        }
    }

    /// Turn CENTER's CUT OFF on the synth through `values`, `gap` ms apart, while the window watches.
    fn shown(r: &mut Rig, values: &[u8], gap: u64) {
        r.click("Watch me");
        for &v in values {
            r.synth.send_cc(1, panel::DLPF_CUTOFF, v);
            std::thread::sleep(Duration::from_millis(gap));
        }
        let last = values[values.len() - 1];
        for _ in 0..200 {
            if r.live(1, panel::DLPF_CUTOFF) == last {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(r.live(1, panel::DLPF_CUTOFF), last, "the knob was read");
        r.h.run_steps(2);
        r.h.get_by_label_contains("1 control so far");
        r.click("Done");
    }

    /// Watch me, a knob turned on the synth, Done: the line says from where to where on the knob's own
    /// dial and in how long, and it plays back.
    #[test]
    fn a_movement_shown_on_the_synth_plays_back() {
        let mut r = Rig::new("shown", crate::app::DEFAULT_WINDOW);
        r.engine.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::DLPF_CUTOFF, 64));
        shown(&mut r, &(65..=100).collect::<Vec<u8>>(), 10);
        r.h.get_by_label_contains("CENTER CUT OFF: 5.0 to 7.9 in 0.");
        assert!(r.h.query_by_label("As you turned it").is_none(), "nothing is bent yet");
        // It turns what is kept: said, not played to no effect.
        r.click("Keep CENTER");
        r.click("Play it back");
        assert!(r.engine.status().trajectory.is_none());
        let said = r.h.state().refusal.clone().unwrap();
        assert!(said.contains("what you keep, CENTER"), "{said}");
        r.click("Keep CENTER");
        r.click("Play it back");
        assert_eq!(r.engine.status().trajectory.map(|t| t.name), Some("Your movement".to_string()));
    }

    /// A mode that asks for a kept part says once in the window that it stays, and again in the next
    /// run. Kept while the mode has it somewhere else, the player's own value is back at the stop.
    #[test]
    fn a_mode_says_what_it_leaves_because_it_is_kept() {
        let mut r = Rig::new("stays", crate::app::DEFAULT_WINDOW);
        let cutoff = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
        r.engine.write(|s| s.set_cc_live(cutoff.0, cutoff.1, 100));
        let run = r.engine.arm_restore();
        r.engine.write_restorable(run, &[(cutoff.0, cutoff.1, 10)], &[]).unwrap();
        r.click("Keep LEFT");
        assert_eq!(r.live(0, cutoff.1), 10, "Keep moves nothing");
        let notice = |r: &Rig| r.h.state().notice.clone().map(|n| n.0).unwrap_or_default();
        for again in [false, true] {
            let run = if again { r.engine.arm_restore() } else { run };
            r.engine.write_restorable(run, &[(cutoff.0, cutoff.1, 30)], &[]).unwrap();
            r.h.run_steps(2);
            assert!(notice(&r).starts_with("Still keeping LEFT."), "{}", notice(&r));
            r.picture("keep_stays");
            r.engine.finish_restore(run);
            assert_eq!(r.live(0, cutoff.1), 100, "the player's own");
            for _ in 0..200 {
                if r.engine.read(|s| s.hands.kept_from_the_job().is_empty()) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            r.h.run_steps(2);
            r.h.state_mut().notice = None;
        }
    }

    /// Where the synth sent only the ends, the window says so. Its line is bent with the pointer, plays
    /// through the bend, and goes back to what was shown.
    #[test]
    fn a_movement_with_only_its_ends_is_told_so_and_can_be_bent() {
        for (size, name) in [(crate::app::DEFAULT_WINDOW, "keep_shown"), (crate::app::MIN_WINDOW, "keep_shown_min")] {
            let mut r = Rig::new(name, size);
            r.engine.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::DLPF_CUTOFF, 40));
            shown(&mut r, &[41, 110], 700);
            let ends = "CENTER CUT OFF: 3.1 to 8.7, start and end only";
            r.h.get_by_label_contains(ends);
            let line = r.h.get_by_label("The way of CENTER CUT OFF");
            line.scroll_to_me();
            r.h.run_steps(4);
            let line = r.h.get_by_label("The way of CENTER CUT OFF").rect();
            assert!(r.h.ctx.content_rect().contains_rect(line), "{line:?} is not in the window");
            // It rests low until its end. Take it a third of the way along and pull it up.
            let at = |x: f32, value: f32| line.lerp_inside(Vec2::new(x, 0.9 - 0.8 * value / 127.0));
            r.h.drag_at(at(0.4, 41.0));
            r.h.run_steps(2);
            for step in 1..=4u8 {
                r.h.hover_at(at(0.4, 41.0 + 10.0 * f32::from(step)));
                r.h.run_steps(1);
            }
            r.picture(name);
            r.h.drop_at(at(0.4, 81.0));
            r.h.run_steps(4);
            assert!(r.h.query_by_label_contains(ends).is_none());
            r.h.get_by_label_contains(", as you bent it");
            let from = r.synth.received().len();
            r.click("Play it back");
            for _ in 0..300 {
                if r.engine.status().trajectory.is_none() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let sent: Vec<u8> = r.synth.received_since(from).iter().filter(|m| m[..2] == [0xB1, panel::DLPF_CUTOFF]).map(|m| m[2]).collect();
            assert!(sent.iter().filter(|v| (50..=75).contains(*v)).count() > 5, "it did not play through the bend: {sent:?}");
            r.click("As you turned it");
            r.h.get_by_label_contains(ends);
        }
    }

    #[test]
    fn controls_go_by_the_panels_words() {
        assert_eq!(plain("panel_2.reso_1"), "CENTER RESONATOR 1");
        assert_eq!(plain("panel_1.reso_intensity"), "LEFT RESONANCE INTENSITY");
        assert_eq!(plain("panel_3.cutoff"), "RIGHT CUT OFF");
        assert_eq!(plain("mixer.sh_clock"), "mixer sh clock");
    }
}
