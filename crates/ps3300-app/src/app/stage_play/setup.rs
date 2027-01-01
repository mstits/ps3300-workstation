//! SET UP: what is set between songs, in the room between the header and the modes. It is eight boxes of
//! one size in four columns. The large page shows them all; the small one shows a column at a time as a
//! pair, picked by the four buttons over it.
//!
//! What the first page does not have is here: INPUT, with the button that opens the microphone, and ECHO
//! CANCELLING; the mode's own further controls (VOCODER's CHOIR, BREATH, STRANGE and VOICES, SING's ROOT,
//! TEMPO and METER, CHIRP's whole list of characters) and MATCH's nine resonators as they were sent, and DISPLAY; SCENES and THE LOOP; THE RECORDER and THE RUN with its latency.

use eframe::egui::{Color32, Rect, Ui};
use ps3300_audio::looper::LoopState;
use ps3300_core::scene::MAX_NAME;
use ps3300_core::settings::{EchoPreset, LOOP_LEVEL_DB, SING_METER_BEATS, SING_METER_BPM, SingKey, SingScale, Tonic};
use ps3300_core::voice_mix::DIALS;

use super::{Ask, Cell, LEAST, LoopAsk, PLAIN, Plan, Player, SetUp, WHITE, character_of, faces, fitted, slot, stroke, tonic_names, words, wrapped};
use crate::app::panel_pen::{SILK, SILK_SOFT};
use crate::app::rings::{self, NoteOrder};
use crate::app::stage_parts::{Cap, Lay, Page, Press, Range, Step, Turn};
use crate::app::stage_switch::StageMode;
use crate::app::stage_view::View;
use crate::echo_ui;
use crate::widgets::{KORG_ORANGE, WARN_ORANGE};

const LEAVES: [(&str, &str); 4] = [
    ("INPUT", "The microphone, the synth's input and echo cancelling"),
    ("MODE", "What else this mode has, and what the display shows"),
    ("SCENES", "The scenes and the rest of the loop"),
    ("RECORDER", "The recorder, and how the mode runs"),
];

pub(super) fn body(p: &mut Page<'_>, plan: &Plan, at: &Player, set: &SetUp, asks: &mut Vec<Ask>) {
    let Cell { x0, x1, .. } = plan.panel;
    let (y0, y1) = (plan.head, plan.modes);
    let draw = |p: &mut Page<'_>, i: usize, cell: Cell, asks: &mut Vec<Ask>| {
        let mut part = Part { p, cell, at, set };
        match i {
            0 => part.input(asks),
            1 => part.echo(asks),
            2 => part.mode(asks),
            3 => part.display(asks),
            4 => part.scenes(asks),
            5 => part.looped(asks),
            6 => part.recorder(asks),
            _ => part.run(),
        }
    };
    if p.big {
        let (w, m) = ((x1 - x0) / 4.0, (y0 + y1) / 2.0);
        p.pen.rule(x0, m, x1, m);
        for i in 0..8 {
            let x = x0 + w * (i / 2) as f32;
            if i % 2 == 0 && i > 0 {
                p.pen.rule(x, y0, x, y1);
            }
            draw(p, i, if i % 2 == 0 { Cell::new(x, y0, x + w, m) } else { Cell::new(x, m, x + w, y1) }, asks);
        }
        return;
    }
    let tabs = y0 + TABS;
    p.pen.rule(x0, tabs, x1, tabs);
    let (w, middle) = ((x1 - x0) / 4.0, (x0 + x1) / 2.0);
    for (i, (name, tip)) in LEAVES.into_iter().enumerate() {
        let says = format!("SET UP {name}");
        let cap = Cap { w: 60.0, h: 18.0, px: LEAST };
        if p.press(x0 + w * (i as f32 + 0.5), tabs - 15.0, cap, &Press::new(name, tip).says(&says).lamp(set.leaf == i)).clicked() {
            asks.push(Ask::Leaf(i));
        }
    }
    p.pen.rule(middle, tabs, middle, y1);
    let leaf = set.leaf.min(3) * 2;
    draw(p, leaf, Cell::new(x0, tabs, middle, y1), asks);
    draw(p, leaf + 1, Cell::new(middle, tabs, x1, y1), asks);
}

/// One box: its content is laid out from its middle in units of 370 by 277, the large page's.
struct Part<'a, 'b> {
    p: &'a mut Page<'b>,
    cell: Cell,
    at: &'a Player,
    set: &'a SetUp,
}

/// The height of the small page's four buttons.
pub(super) const TABS: f32 = 70.0;

/// Half the width a box's content takes.
const HALF: f32 = 157.0;

impl Part<'_, '_> {
    /// A place in the box: `x` from its middle, `y` from its top.
    fn x(&self, x: f32) -> f32 {
        self.cell.mid().0 + x
    }

    fn y(&self, y: f32) -> f32 {
        self.cell.y0 + y * (self.cell.h() / 277.0).min(1.0)
    }

    fn px(&self) -> f32 {
        if self.p.big { 17.0 } else { LEAST }
    }

    fn cap(&self) -> Cap {
        Cap { w: 52.0, h: if self.p.big { 28.0 } else { 24.0 }, px: self.px() }
    }

    fn head(&self, y: f32, text: &str) -> Rect {
        self.p.ink_as(self.x(-HALF), self.y(y), self.px() + 3.0, text, SILK, Lay::Left)
    }

    fn line(&self, y: f32, room: f32, text: &str, ink: Color32) {
        fitted(self.p, self.x(-HALF), self.y(y), self.px(), LEAST, room, text, ink, Lay::Left);
    }

    /// A line that goes on in a second row when one does not hold it, at its two spaces if both parts fit.
    /// What two rows do not hold is cut, and the whole of it is on hover.
    fn two_lines(&self, y: f32, room: f32, text: &str, ink: Color32) {
        let (p, px) = (&*self.p, self.px());
        if p.wide(text, LEAST) <= 0.985 * room {
            return self.line(y, room, text, ink);
        }
        let fits = |row: &str| p.wide(row, px) <= room;
        let in_two = text.split_once("  ").filter(|(first, rest)| fits(first) && fits(rest));
        let words = || text.match_indices(' ').rev().map(|(i, _)| (text[..i].trim_end(), text[i..].trim_start())).find(|(first, _)| fits(first));
        let Some((first, rest)) = in_two.or_else(words) else { return self.line(y, room, text, ink) };
        let second = p.cut(rest, px, room);
        let rect = p.ink_as(self.x(-HALF), self.y(y - 4.0), px, first, ink, Lay::Left);
        let rect = rect.union(p.ink_as(self.x(-HALF), self.y(y + 17.0), px, &second, ink, Lay::Left));
        p.named(rect, text, if second == rest { "" } else { text });
    }

    /// The same as `line` with more to say on hover.
    fn tell(&self, y: f32, room: f32, (text, tip): (&str, &str), ink: Color32) {
        let px = (self.px() * (0.985 * room / self.p.wide(text, self.px())).min(1.0)).max(LEAST);
        self.p.say(self.x(-HALF), self.y(y), px, room, text, ink, Lay::Left, tip);
    }

    #[allow(clippy::too_many_arguments)]
    fn press(&self, x: f32, y: f32, name: &str, says: &str, tip: &str, ready: bool) -> bool {
        self.p.press(self.x(x), self.y(y), self.cap(), &Press::new(name, tip).says(says).ready(ready)).clicked()
    }

    /// A knob with its name over it and its value under it.
    fn knob(&self, (x, y): (f32, f32), name: &str, v: f32, range: Range, reads: &str, tip: &str) -> Option<f32> {
        let (p, px, r) = (&*self.p, self.px(), 27.0);
        let (x, y) = (self.x(x), self.y(y));
        p.ink(x, y - r - 23.0, px, name);
        p.ink_as(x, y + r + 21.0, px, reads, SILK, Lay::Middle);
        p.knob(Turn { x, y, r: r / p.part(1.0), says: name, ready: true, tip }, v, range, &PLAIN, |_| reads.to_owned())
    }

    fn input(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "MICROPHONE");
        self.line(54.0, 2.0 * HALF, &self.set.mic, SILK_SOFT);
        let tip = "The mode learns your level, range, brightness and breath from your voice as you use it, and keeps them for this microphone. A new voice or a moved microphone takes over as it is heard";
        self.tell(80.0, 2.0 * HALF, (&self.set.learned, tip), SILK_SOFT);
        self.head(128.0, "SYNTH'S INPUT");
        self.line(158.0, 2.0 * HALF, &self.set.synth_input, SILK_SOFT);
        // Beside SETTINGS, which picks what it opens.
        if self.set.mic_opens && self.press(-HALF + 150.0, 240.0, "OPEN MIC", "OPEN MICROPHONE", "Open the microphone for voice control. If none is selected, this saves System input in Settings.", true) {
            asks.push(Ask::OpenMic);
        }
        if self.press(-HALF + 38.0, 240.0, "SETTINGS", "SETTINGS", "Choose the microphone and see its level, the synth's input, the ports and the outputs", true) {
            asks.push(Ask::Settings);
        }
    }

    fn echo(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "ECHO CANCELLING");
        const NAMES: [&str; 5] = ["AUTO", "PHONES", "DESK", "ROOM", "CUSTOM"];
        let steps: Vec<Step<'_>> = NAMES.iter().zip(EchoPreset::ALL).map(|(name, e)| Step { name, hint: echo_ui::preset_hint(e) }).collect();
        let at = EchoPreset::ALL.iter().position(|e| *e == self.set.echo);
        let turn = Turn { x: self.x(0.0), y: self.y(120.0), r: 32.0 / self.p.part(1.0), says: "ECHO", ready: true, tip: "" };
        if let Some(i) = self.p.selector(turn, &steps, at, (-88.0, 88.0), 0.0) {
            asks.push(Ask::Echo(EchoPreset::ALL[i]));
        }
        let (p, px, y) = (&*self.p, self.px(), self.y(204.0));
        let text = p.ink_as(self.x(-HALF), y, px, "synth in the mic", SILK_SOFT, Lay::Left);
        let (from, to) = (p.across(text.right()) + px, self.x(HALF));
        slot(p, Cell::new(from, y - 6.0, to, y + 6.0), self.set.echo_level, WHITE);
        let mark = from + (to - from) * self.set.echo_from;
        stroke(p, (mark, y - 11.0), (mark, y + 11.0), SILK);
        let tip = "The synth in the mic against everything else it hears. AUTO starts at the mark";
        p.named(p.pen.rect(from, y - 6.0, to, y + 6.0), &self.set.echo_whole, tip);
        self.tell(236.0, 2.0 * HALF, (&self.set.echo_says, &self.set.echo_whole), if self.set.echo_warns { WARN_ORANGE } else { SILK_SOFT });
    }

    fn mode(&mut self, asks: &mut Vec<Ask>) {
        let at = self.at;
        let name = words::title(at.mode);
        self.head(24.0, &if matches!(at.mode, StageMode::Vocoder | StageMode::Sing | StageMode::Chirp | StageMode::Match) { format!("MORE OF {name}") } else { name.clone() });
        match at.mode {
            StageMode::Vocoder => {
                for (i, dial) in [3, 4, 5].into_iter().enumerate() {
                    let (d, v) = (DIALS[dial], f32::from(at.set.voice.values()[dial]));
                    let range = Range { low: f32::from(d.lowest), high: 100.0, start: 0.0 };
                    asks.extend(self.knob(((i as f32 - 1.0) * 116.0, 112.0), d.label, v, range, &format!("{v:.0}"), d.hint).map(|v| Ask::Voice(dial, v)));
                }
                if self.press(-HALF + 38.0, 240.0, "VOICES", "VOICES", "The voices you kept, a blend of two, and a voice like the one in a recording", true) {
                    asks.push(Ask::Voices);
                }
                self.characters(asks);
            }
            StageMode::Chirp => {
                let cell = Cell::new(self.x(-HALF), self.y(48.0), self.x(HALF), self.y(180.0));
                let pending = at.set.release_cue().map(|cue| format!("Playing {}. {cue}.", character_of(at)));
                let text = pending.as_deref().unwrap_or("Every character learned from recordings is in the list. CHARACTER at the top of the first page goes through them one by one.");
                wrapped(self.p, cell, self.px(), text, SILK_SOFT);
                self.characters(asks);
            }
            StageMode::Sing => self.sing(asks),
            StageMode::Off | StageMode::Witness => {
                let playing = at.mode == StageMode::Witness;
                let cell = Cell::new(self.x(-HALF), self.y(48.0), self.x(HALF), self.y(180.0));
                let help = "Hold C and G on the synth. Slide right for major, let go of the slide for minor. Release keys, then press PATCH to stop.";
                wrapped(self.p, cell, self.px(), help, SILK_SOFT);
                let (label, name, mode) = if playing {
                    ("STOP", "STOP FALSE WITNESS", StageMode::Off)
                } else {
                    ("FALSE WITNESS", "FALSE WITNESS", StageMode::Witness)
                };
                if self.press(0.0, 240.0, label, name, "Play a fifth on LEFT. The gesture takes over CENTER and RIGHT volumes. Requires multi-channel MIDI.", true) {
                    asks.extend([Ask::SetUp(false), Ask::Mode(mode)]);
                }
            }
            StageMode::Movement => {
                let cell = Cell::new(self.x(-HALF), self.y(48.0), self.x(HALF), self.y(180.0));
                wrapped(self.p, cell, self.px(), "The movement is drawn in its own window on the front panel, in Macros, Movement.", SILK_SOFT);
            }
            StageMode::Match => {
                self.line(54.0, 2.0 * HALF, "each panel's resonators, as it was sent them", SILK_SOFT);
                faces::resonators(self.p, [-108.0, 0.0, 108.0].map(|x| self.x(x)), (self.y(165.0), 48.0), self.px(), at);
            }
            _ => {
                let cell = Cell::new(self.x(-HALF), self.y(48.0), self.x(HALF), self.y(180.0));
                let says = if at.mode == StageMode::Sentence {
                    "The kept sounds and their dials are on the front panel, in Start here, Transform, Play from the keys.".into()
                } else {
                    format!("All that {name} has is on the first page.")
                };
                wrapped(self.p, cell, self.px(), &says, SILK_SOFT);
            }
        }
    }

    /// The list of characters, from a button.
    fn characters(&self, asks: &mut Vec<Ask>) {
        use eframe::egui::{Button, Label, ScrollArea, Sense};

        let (p, set) = (&*self.p, &self.at.set);
        let menu = p.press(self.x(HALF - 44.0), self.y(240.0), self.cap(), &Press::new("CHARACTER", "All of them, in a list").says("CHARACTER LIST"));
        p.menu(&menu, |ui: &mut Ui| {
            if self.at.mode == StageMode::Vocoder {
                for (i, name) in set.characters.iter().enumerate() {
                    let row = ui.selectable_label(set.character == Some(i), name.as_str());
                    let row = if let Some(about) = set.about.get(i) { row.on_hover_text(about) } else { row };
                    if row.clicked() {
                        asks.push(Ask::Character(i));
                    }
                }
                return;
            }
            ui.set_width(382.0);
            let height = (ui.ctx().content_rect().height() * 0.45).min(380.0);
            // A popup starts with a smaller layout area than the window. Let the list
            // grow to fit its rows before scrolling the rest.
            ScrollArea::vertical().min_scrolled_height(height).max_height(height).show(ui, |ui| {
                if let Some(release) = set.release_cue() {
                    ui.strong(release);
                }
                if set.chirp_chord_size {
                    ui.label("Keep C6 down and add A5, then F5.");
                }
                let mut learned = false;
                for (i, name) in set.characters.iter().enumerate() {
                    // A learned name can differ from a built-in name by case alone.
                    let cue = match name.as_str() {
                        "chirp" => Some("Hold a key for whistles and glides."),
                        "Bright" if set.chirp_chord_size => Some("Hold C6 for short, high chirps."),
                        "Bright" => Some("Tap C6 for short, high chirps."),
                        "Low" => Some("Hold C6 for slow, low bends."),
                        "Bramble" => Some("Tap C6. Play fast to scare it."),
                        _ => None,
                    };
                    let button = Button::selectable(set.character == Some(i), name.as_str()).wrap();
                    let row = if let Some(cue) = cue {
                        ui.horizontal(|ui| {
                            let row = ui.add_sized([122.0, 24.0], button);
                            // The tip shares its button's action and keyboard stop.
                            row.union(ui.add(Label::new(cue).wrap().selectable(false).sense(Sense::CLICK)))
                        }).inner
                    } else {
                        if !learned {
                            ui.separator();
                            ui.strong("From recordings");
                            learned = true;
                        }
                        ui.add(button)
                    };
                    let tip = cue.unwrap_or("Hold a key and follow the rhythm of the phrase.");
                    let detail = set.about.get(i).map_or_else(|| tip.to_owned(), |about| format!("{tip}\n{about}"));
                    if row.on_hover_text(detail).clicked() {
                        asks.push(Ask::Character(i));
                        ui.close();
                    }
                }
                for (name, why) in &set.unread {
                    let row = ui.add_enabled(false, Button::selectable(false, format!("{name} (not loaded)")).wrap());
                    ui.ctx().accesskit_node_builder(row.id, |node| node.set_description(why.as_str()));
                    ui.add(Label::new(why).wrap());
                }
            });
        });
        let x = self.x(HALF - 44.0) - self.cap().w / 2.0 - 34.0;
        fitted(p, x, self.y(240.0), self.px(), LEAST, 110.0, &character_of(self.at), crate::widgets::KORG_ORANGE, Lay::Right);
    }

    fn sing(&mut self, asks: &mut Vec<Ask>) {
        let (key, px) = (self.at.set.key, self.px());
        let own = matches!(key.scale, SingScale::Major | SingScale::Minor);
        // The naturals at their ticks; a flat or a sharp is said in the title.
        let names = tonic_names();
        let steps: Vec<Step<'_>> = names.iter().map(|n| Step { name: if n.len() == 1 { n } else { "" }, hint: n }).collect();
        let (x, y) = (self.x(-HALF + 58.0), self.y(140.0));
        self.p.ink(x, self.y(62.0), px, &if own { format!("ROOT {}", names[key.tonic as usize]) } else { "ROOT".to_owned() });
        let tip = if own { "The note the key is named for" } else { "Turn KEY to MAJOR or MINOR for a key of your own" };
        let turn = Turn { x, y, r: 28.0 / self.p.part(1.0), says: "ROOT", ready: own, tip };
        if let Some(i) = self.p.selector(turn, &steps, Some(key.tonic as usize), (-150.0, 150.0), 0.0) {
            asks.push(Ask::SingKey(SingKey { tonic: Tonic::ALL[i], ..key }));
        }
        let range = Range { low: f32::from(SING_METER_BPM.0), high: f32::from(SING_METER_BPM.1), start: 100.0 };
        // The number under the knob is the one SING counts by.
        let (v, played) = (self.set.bpm, self.set.bpm_played);
        let tip = if v == played { "The meter's beats a minute".to_owned() } else { format!("The outside clock sets the tempo while it runs. This knob, at {v:.0}, is for when it stops") };
        asks.extend(self.knob((HALF - 40.0, 112.0), "TEMPO", v, range, &format!("{played:.0}"), &tip).map(Ask::Bpm));
        let at = SING_METER_BEATS.iter().position(|b| *b == self.set.beats).unwrap_or(0);
        let reads = if self.set.beats == 0 { "METER OFF".to_owned() } else { format!("METER {}", self.set.beats) };
        let tip = "Beats a bar. The first note sung on beat 1 is louder. A press goes on to the next";
        if self.press(HALF - 40.0, 246.0, &reads, "METER", tip, true) {
            asks.push(Ask::Beats(SING_METER_BEATS[(at + 1) % SING_METER_BEATS.len()]));
        }
    }

    fn display(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "DISPLAY");
        let steps = View::ALL.map(|v| Step { name: v.name(), hint: v.hint() });
        let at = View::ALL.iter().position(|v| *v == self.at.view);
        let rings = self.at.view == View::Rings;
        let turn = Turn { x: self.x(if rings { -48.0 } else { 0.0 }), y: self.y(140.0), r: 32.0 / self.p.part(1.0), says: "DISPLAY", ready: true, tip: "" };
        if let Some(i) = self.p.selector(turn, &steps, at, (-120.0, 120.0), 17.0) {
            asks.push(Ask::View(View::ALL[i]));
        }
        if rings {
            let [(_, one, hint), (_, other, other_hint)] = rings::ORDERS;
            if let Some(low) = self.p.two(self.x(HALF - 38.0), self.y(140.0), "ORDER", (one, other), self.set.order == NoteOrder::Fifths, (hint, other_hint)) {
                asks.push(Ask::Order(if low { NoteOrder::Fifths } else { NoteOrder::Semitones }));
            }
        }
        self.line(236.0, 2.0 * HALF, "what stands in the face's place", SILK_SOFT);
    }

    fn scenes(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "SCENES");
        let set = self.set;
        let cap = Cap { h: self.cap().h - 2.0, ..self.cap() };
        for (i, name) in set.scenes.iter().take(8).enumerate() {
            let (x, y) = ((i % 4) as f32 * 86.0 - 129.0, 102.0 + (i / 4) as f32 * 82.0);
            let (print, cap) = self.p.legend_rows(&name.to_uppercase(), cap, LEAST, 80.0);
            let coming = set.coming == Some(i);
            let mode = set.scene_modes.get(i).map_or(String::new(), |m| format!(", with {m}"));
            let (says, tip) = (format!("SCENE {name}"), if coming { format!("{name} is coming") } else { format!("Change to {name}{mode}") });
            let press = Press::new(&print, &tip).says(&says).lamp(set.scene == Some(i));
            if self.p.press(self.x(x), self.y(y), cap, &if coming { press.ink(KORG_ORANGE) } else { press }).clicked() {
                asks.push(Ask::Scene(i));
            }
        }
        if set.scenes.is_empty() {
            let cell = Cell::new(self.x(-HALF), self.y(48.0), self.x(HALF), self.y(180.0));
            wrapped(self.p, cell, self.px(), "Name this sound and save it. One press brings it all back: the patch, the mode and its controls.", SILK_SOFT);
        }
        let mut name = set.scene_name.clone();
        let y = self.y(248.0);
        let rect = (self.x(-HALF), y - 14.0, self.x(8.0), y + 14.0);
        let typed = self.p.field(rect, &mut name, "new scene", MAX_NAME).on_hover_text("The new scene's name");
        if name != set.scene_name {
            asks.push(Ask::SceneName(name.clone()));
        }
        let enter = typed.lost_focus() && self.p.ui.input(|i| i.key_pressed(eframe::egui::Key::Enter));
        let ready = !name.trim().is_empty();
        let tip = "Save this patch, Stage mode and controls. If the name is taken, review the scene before replacing it.";
        if self.press(44.0, 248.0, "SAVE", "SAVE SCENE", tip, ready) || enter && ready {
            asks.push(Ask::SaveScene);
        }
        if self.press(HALF - 34.0, 248.0, "SET LIST", "SET LIST", "Every scene: order, rename and forget them, and teach pedals and knobs what to do", true) {
            asks.push(Ask::SetList);
        }
    }

    fn looped(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "THE LOOP");
        let s = &self.at.looped;
        let there = s.state != LoopState::Empty;
        let layers = match s.layers {
            _ if !there => "the LOOP button starts one".to_owned(),
            _ if s.state == LoopState::Recording && s.waiting => "First layer on the beat".to_owned(),
            _ if s.state == LoopState::Recording => "Recording first layer".to_owned(),
            1 => "1 layer".to_owned(),
            n => format!("{n} layers"),
        };
        self.line(54.0, 2.0 * HALF, &layers, SILK_SOFT);
        let recording = s.state == LoopState::Recording;
        let presses = [
            (LoopAsk::Undo, "UNDO", "UNDO LAYER", s.state == LoopState::Overdubbing || s.layers > 1, "Take the newest layer away"),
            (LoopAsk::Redo, "REDO", "REDO LAYER", s.undone > 0, "Put the layer undone back"),
            (LoopAsk::Clear, "CLEAR", "CLEAR LOOP", there, "Review all layers before erasing the loop, including layers you can redo"),
            (LoopAsk::Keep, "KEEP", "KEEP LOOP", there && !recording && !self.at.busy, "Write each layer, and all of them together, as WAV files"),
        ];
        for (i, (what, name, says, ready, tip)) in presses.into_iter().enumerate() {
            if self.press((i % 2) as f32 * 82.0 - HALF + 32.0, 132.0 + (i / 2) as f32 * 74.0, name, says, tip, ready) {
                asks.push(Ask::Loop(what));
            }
        }
        let range = Range { low: LOOP_LEVEL_DB.0, high: LOOP_LEVEL_DB.1, start: 0.0 };
        let v = self.set.loop_db;
        let tip = format!("How loud the loop plays, over how it was played{}", s.heard_on.as_ref().map_or(String::new(), |d| format!(". It plays on {d}")));
        asks.extend(self.knob((HALF - 40.0, 158.0), "LEVEL", v, range, &format!("{v:.0} dB"), &tip).map(Ask::LoopLevel));
    }

    fn recorder(&mut self, asks: &mut Vec<Ask>) {
        self.head(24.0, "RECORDER");
        let last = self.set.last_take.as_ref().map_or_else(|| "the RECORD button starts a take".to_owned(), |t| format!("last {t}"));
        match &self.set.take {
            Some((says, wrong)) => self.two_lines(54.0, 2.0 * HALF, says, if *wrong { WARN_ORANGE } else { SILK_SOFT }),
            None => self.line(54.0, 2.0 * HALF, &last, SILK_SOFT),
        }
        let tip = "Save what was heard in the last 60 s, though nothing was recording";
        if self.press(-122.0, 150.0, "KEEP\n60 s", "KEEP LAST MINUTE", tip, !self.at.busy) {
            asks.push(Ask::KeepLastMinute);
        }
        let tip = self.set.last_take.as_deref().unwrap_or("No take is kept yet");
        if self.press(-54.0, 150.0, "SHOW\nFILES", "SHOW FILES", tip, self.set.last_take.is_some()) {
            asks.push(Ask::ShowFiles);
        }
        let tip = "Choose two finished Record takes and line up their synth tracks. Opens a review first. Nothing plays automatically.";
        if self.press(23.0, 150.0, "COMPARE\nTAKES", "COMPARE TAKES", tip, true) {
            asks.push(Ask::CompareTakes);
        }
        let hints = ("A take is the synth alone", "Also write the microphone, as a second file that begins at the same moment");
        if let Some(on) = self.p.two(self.x(HALF - 46.0), self.y(150.0), "MIC TRACK", ("OFF", "ON"), self.set.mic_track, hints) {
            asks.push(Ask::MicTrack(on));
        }
        self.line(236.0, 2.0 * HALF, if self.set.mic_track { "the synth and the microphone, a file each" } else { "the synth alone" }, SILK_SOFT);
    }

    fn run(&self) {
        let name = words::title(self.at.mode);
        self.head(24.0, "THE RUN");
        let set = self.set;
        let (ran, until) = set.ran.as_ref().map_or_else(|| (name.clone(), ""), |(t, tip)| (format!("{name}, {t}"), *tip));
        let (beat, beat_tip) = set.beat.clone().unzip();
        let rows = [
            ("MODE", Some(ran), until),
            ("LATENCY", Some(set.latency.clone()), set.latency_tip.as_str()),
            ("KEYS", set.last_key.clone(), set.keys_tip.as_str()),
            ("COUNT", set.counts.clone(), "The beat SING is on. The downbeat sings louder"),
            ("CLOCK", set.clock.clone(), "The outside clock sets the tempo and lands the scenes. SET LIST has its controls"),
            ("BEAT", beat, beat_tip.as_deref().unwrap_or_default()),
        ];
        let (p, px) = (&*self.p, self.px());
        // What is not there has no row.
        for (i, (title, says, tip)) in rows.iter().filter_map(|(title, says, tip)| Some((title, says.as_ref()?, tip))).enumerate() {
            let y = self.y(62.0 + 37.0 * i as f32);
            p.ink_as(self.x(-HALF), y, px, title, SILK, Lay::Left);
            let (x, right) = (self.x(-HALF + 96.0), self.x(HALF));
            let px = (px * (0.985 * (right - x) / p.wide(says, px)).min(1.0)).max(LEAST);
            let ink = if *title == "LATENCY" && set.latency_warns { WARN_ORANGE } else { SILK_SOFT };
            p.say(x, y, px, right - x, says, ink, Lay::Left, tip);
        }
    }
}
