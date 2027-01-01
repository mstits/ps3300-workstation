//! Play it from the keys: the second way on from a recording chosen in Find a Sound. The recording is
//! fitted by the function behind voice_to_gesture's `play_from_a_key` (`ps3300_mcp::played_sound::keep`),
//! and every way that worked is kept as a phrase, which Play from the keys plays. A struck one can have
//! the app's own breath put under it ([`breath`]), here or there.
//!
//! Nothing here opens an input or moves a control, and nothing sounds but by Hear it, which is the other
//! page's. The fit and the weave read files on a thread of their own, so a run, a trajectory, PANIC, a
//! lost synth and an agent taking control leave them alone. These end them, and then nothing is kept:
//! Cancel and Back, another recording, Make it again under another name, another tab or page of Sound Lab,
//! its closing and Stage (`Finder::rest_unless_shown`), and the app closing (the drop of [`AtWork`]). Each
//! leaves one line in the log. What was being worked out goes on to its end on its thread, a few seconds at
//! most, and is dropped.
use super::*;
use crate::app::breath::{self, AtWork, Woven};
use crate::app::pick_file;
use crate::app::stage_play::words::key_name;
use ps3300_core::phrase::Store;
use ps3300_core::play_sound::{Kind, MOST_S};
use ps3300_mcp::played_sound::{self, Kept, KeptWay, Refused, TooLong};
use ps3300_mcp::voice_tools::{MAX_READ_S, VoiceTake};
use std::path::Path;
use std::time::SystemTime;

/// The tab of Transform that plays kept sounds, as `start.rs` names it.
const TAB: &str = "Play from the keys";
/// The longest name, so that the longest way's name still fits behind it.
const LONGEST: usize = 31;
/// What the page does, a step a card.
const STEPS: [(&str, &str); 3] = [
    ("Start", "Name the sound and press Start. The app reads the recording, and nothing sounds."),
    ("Compare", "It keeps up to three ways to play it, and says how near each one comes."),
    ("Play", "Choose a way with Play it, then play it from any key."),
];
/// Height of the drawn level of a long recording, points.
const LEVEL: f32 = 46.0;

#[derive(Default)]
enum Stands {
    /// It asks for a name.
    #[default]
    Asks,
    Listens(AtWork<Kept>),
    Ready(Box<Kept>),
}

/// The breath under the struck way of an answer.
#[derive(Default)]
enum Breath {
    #[default]
    None,
    Weaves(AtWork<Woven>),
    There(Woven),
}

/// What the player asked for: the kept sound to open, and whether it is to sound at once.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Play {
    pub(super) name: String,
    pub(super) hear: bool,
}

/// What was pressed on an answer.
enum Press {
    Play(Play),
    /// Under the kept strike of this name.
    Breathe(String),
    /// The breath that is being made.
    Cancel,
}

/// The page in place of the WAV tab's own while it is open.
#[derive(Default)]
pub(super) struct Keys {
    pub(super) open: bool,
    /// The recording the rest is about.
    pub(super) path: String,
    /// The time and size of its file, which tell it from another one recorded under the same name.
    mark: Option<(SystemTime, u64)>,
    name: String,
    stands: Stands,
    breath: Breath,
    /// The recording is over [`MOST_S`], and this is the part of it to take.
    long: Option<TooLong>,
    /// Why nothing was kept, in words.
    problem: String,
    /// What the player asked to play. The caller takes it.
    pub(super) play: Option<Play>,
    /// What the phrases just kept say they were made by. The caller takes it, with [`Self::path`].
    pub(super) made_by: Vec<String>,
    /// Tests: a fit or a weave waits for this before it reads anything.
    #[cfg(test)]
    gate: Option<Arc<std::sync::Mutex<()>>>,
}

/// The time and size of the file at `path`. None when there is none, and then what was heard of it stands.
fn mark(path: &str) -> Option<(SystemTime, u64)> {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

/// A name for the recording at `path` that no kept sound has: the file's own, or "Sound".
fn proposed(path: &str, store: Option<&Store>) -> String {
    let stem = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let plain: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { ' ' }).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = if words.is_empty() { "Sound" } else { words.as_str() };
    let numbered = |n: usize| {
        let number = if n > 1 { format!(" {n}") } else { String::new() };
        let base: String = words.chars().take(LONGEST - number.len()).collect();
        format!("{}{number}", base.trim_end())
    };
    let free = |name: &String| store.is_none_or(|s| played_sound::free(s, name).is_ok());
    (1..100).map(numbered).find(free).unwrap_or_else(|| numbered(1))
}

/// `text` with a capital and a full stop.
fn sentence(text: &str) -> String {
    let mut letters = text.trim().trim_end_matches('.').chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).chain(['.']).collect()).unwrap_or_default()
}

/// Why a recording was not kept as `name`, for a person.
fn in_words(name: &str, no: &Refused) -> String {
    match no {
        Refused::Name(_) if name.is_empty() => "Give it a name.".into(),
        Refused::Name(_) => format!("A name takes up to {LONGEST} letters, digits, spaces, hyphens and underscores."),
        Refused::Taken(_) => format!("There is a sound called “{name}” already. Choose another name."),
        Refused::Unread(_) => pick_file::unread(),
        other => sentence(&other.to_string()),
    }
}

/// How near a predicted error comes. The steps are round figures between what the first three
/// recordings gave: 2 to 5 dB for the best way of each and 7 to 16 dB for the others.
fn nearness(error_db: f64) -> &'static str {
    match error_db {
        e if e < 6.0 => "It should come close.",
        e if e < 10.0 => "It should sound like it, with differences you can hear.",
        _ => "It should give a rough idea of it.",
    }
}

/// Which key plays it as it was recorded. Noise has no pitch to name, nor has a recording where none
/// was heard: its voiced way stands at the strongest frequency instead.
fn home(way: &KeptWay, pitched: bool) -> String {
    let how = if pitched && way.kind != Kind::Breathed { "at its own pitch" } else { "as recorded" };
    format!("{} plays it {how}.", key_name(way.key))
}

/// What a way sounds like. A key that is held goes round the middle of the sound, so nothing dies away.
fn sounds_like(way: &KeptWay) -> &'static str {
    match way.kind {
        Kind::Struck if !way.rings => "Its strongest pitches, each as strong as it is in the recording",
        kind => kind.says(),
    }
}

/// The level of a long recording from its start to its end, with the part to take in colour.
fn level(ui: &mut Ui, long: &TooLong) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(100.0), LEVEL), egui::Sense::hover());
    let part = long.loudest_from_s..long.loudest_from_s + MOST_S;
    let draw = ui.painter_at(rect);
    draw.rect_filled(rect, 3.0, egui::Color32::from_gray(16));
    let step = rect.width() / long.level.len().max(1) as f32;
    for (i, level) in long.level.iter().enumerate() {
        let at = long.seconds * (i as f64 + 0.5) / long.level.len() as f64;
        let color = if part.contains(&at) { VFD_CYAN } else { SILK_DIM };
        let half = (0.5 * (LEVEL - 8.0) * level).max(0.5);
        draw.vline(rect.left() + step * (i as f32 + 0.5), rect.center().y - half..=rect.center().y + half, (step * 0.8, color));
    }
    let says = format!("Level of the recording, with {:.1} to {:.1} s marked", part.start, part.end);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &says));
}

/// What gives the way kept as `struck` its breath: the button, or the work on it. Nothing once it has one.
fn beside_the_strike(ui: &mut Ui, breath: &Breath, struck: &str) -> Option<Press> {
    match breath {
        Breath::None => {
            let button = ui.button(breath::BUTTON).on_hover_text(breath::TIP);
            button.clicked().then(|| Press::Breathe(struck.to_owned()))
        }
        Breath::Weaves(_) => {
            ui.spinner();
            ui.label("Adding a breath");
            ui.button("Cancel").clicked().then_some(Press::Cancel)
        }
        Breath::There(_) => None,
    }
}

/// The ways that worked, the nearest first. No key plays any of them from this page, so it says where one
/// does. The one with the breath stands above them, in the place of those words: its button goes there and
/// plays it, and it is the only one in colour.
fn answer(ui: &mut Ui, kept: &Kept, breath: &Breath) -> Option<Press> {
    let mut press = None;
    let first = |word: &str| RichText::new(word).strong().color(VFD_CYAN);
    let woven = if let Breath::There(woven) = breath { Some(woven) } else { None };
    if kept.ways.is_empty() {
        ui.colored_label(WARN_ORANGE, "No way to play this recording was found.");
    } else if let Some(woven) = woven {
        ui.horizontal_wrapped(|ui| {
            if ui.button(first("Hear it")).clicked() {
                press = Some(Press::Play(Play { name: woven.name.clone(), hear: true }));
            }
            ui.strong(&woven.name);
        });
        ui.label(format!("{}.", woven.says));
    } else {
        let key = if kept.heard.rings { "tap a key and it plays to its end" } else { "hold a key and it goes on until you let go" };
        ui.label(format!("Kept in Transform, {TAB}. The nearest is first."));
        ui.label(format!("Play it opens that page. Press Hear it there, then {key}."));
    }
    // Closer than by themselves, so that the last line of an answer is in the least window.
    let rule = |ui: &mut Ui| ui.add(egui::Separator::default().spacing(4.0));
    for way in &kept.ways {
        rule(ui);
        ui.horizontal_wrapped(|ui| {
            if ui.button(if woven.is_none() { first("Play it") } else { "Play it".into() }).clicked() {
                press = Some(Press::Play(Play { name: way.name.clone(), hear: false }));
            }
            ui.strong(&way.name);
            if way.kind == Kind::Struck
                && let Some(asked) = beside_the_strike(ui, breath, &way.name)
            {
                press = Some(asked);
            }
        });
        ui.label(format!("{}.", sounds_like(way)));
        ui.label(format!("{} {}", nearness(way.error.all), home(way, kept.heard.pitch_hz.is_some())))
            .on_hover_text("How near it comes is worked out from the synth's measured levels. Your ear decides.");
    }
    rule(ui);
    for (kind, why) in &kept.not_made {
        ui.label(format!("Not made: {}. {}", kind.says(), sentence(why)));
    }
    if let Some(still) = &kept.still {
        ui.label(format!("{} is one steady tone color, to compare.", still.name));
    }
    press
}

impl Keys {
    /// Open the page on the recording at `path`. What was made of the same one before still stands.
    pub(super) fn open_on(&mut self, path: &str, store: Option<&Store>) {
        if self.path != path || self.written_over() {
            *self = Self { path: path.into(), mark: mark(path), name: proposed(path, store), ..Self::default() };
        }
        self.problem.clear();
        self.open = true;
    }

    /// The file is not the one this page heard: it was cut, or recorded again.
    fn written_over(&self) -> bool {
        let now = mark(&self.path);
        now.is_some() && now != self.mark
    }

    /// End a fit or a weave that is at work, so that it keeps nothing. False with none at work, or with
    /// one that had kept all it makes before this came, which the page then shows.
    pub(super) fn halt(&mut self) -> bool {
        if let Stands::Listens(fit) = &self.stands
            && fit.end()
        {
            self.stands = Stands::Asks;
            return true;
        }
        if let Breath::Weaves(weave) = &self.breath
            && weave.end()
        {
            self.breath = Breath::None;
            return true;
        }
        false
    }

    /// Say why the page the player asked for did not open.
    pub(super) fn say(&mut self, why: &str) {
        self.problem = sentence(why);
    }

    fn start(&mut self, ctx: &egui::Context, store: &Store) {
        self.problem.clear();
        if self.written_over() {
            // The part that was marked is one of the old recording.
            self.long = None;
            self.mark = mark(&self.path);
        }
        let part = self.long.as_ref().map(|l| l.loudest_from_s);
        let take = VoiceTake {
            wav: self.path.clone(),
            from_s: part.map(|s| s as f32),
            to_s: part.map(|s| (s + MOST_S) as f32),
            ..Default::default()
        };
        let (store, name) = (store.clone(), self.name.trim().to_owned());
        #[cfg(test)]
        let gate = self.gate.take();
        let fit = AtWork::begin(ctx, format!("the fit of {:?}", self.path), move |halt| {
            #[cfg(test)]
            drop(gate.as_ref().map(|gate| gate.lock()));
            played_sound::keep(&store, &take, &name, [false; 3], None, halt).map_err(|no| match no {
                // The reader's words are the system's. A file that went away has a remedy.
                Refused::Unread(_) if matches!(Path::new(&take.wav).try_exists(), Ok(false)) => {
                    Refused::Other("the file is not there any more. Go back and choose the recording again".into())
                }
                no => no,
            })
        });
        match fit {
            Ok(fit) => self.stands = Stands::Listens(fit),
            Err(no) => self.refuse(no),
        }
    }

    /// Put the app's breath under the strike that is kept as `struck`.
    fn breathe(&mut self, ctx: &egui::Context, store: &Store, struck: &str) {
        self.problem.clear();
        let (store, struck) = (store.clone(), struck.to_owned());
        #[cfg(test)]
        let gate = self.gate.take();
        let weave = AtWork::begin(ctx, format!("the breath under {struck:?}"), move |halt| {
            #[cfg(test)]
            drop(gate.as_ref().map(|gate| gate.lock()));
            breath::weave(&store, &struck, halt)
        });
        match weave {
            Ok(weave) => self.breath = Breath::Weaves(weave),
            Err(no) => self.refuse_breath(&no),
        }
    }

    fn refuse(&mut self, no: Refused) {
        tracing::warn!("Play it from the keys kept nothing of {:?}: {no}", self.path);
        match no {
            Refused::TooLong(long) => self.long = Some(long),
            Refused::Halted => {}
            no => self.problem = in_words(self.name.trim(), &no),
        }
    }

    fn refuse_breath(&mut self, no: &Refused) {
        tracing::warn!("Make it breathe kept nothing under {:?}: {no}", self.name);
        if *no != Refused::Halted {
            self.problem = breath::in_words(no, "Play it");
        }
    }

    /// Take up what the fit or the weave came to, once it has. A breath that was there before the press is
    /// played, for that is what was asked for.
    fn poll(&mut self) {
        if let Stands::Listens(fit) = &self.stands
            && let Some(result) = fit.came_to()
        {
            self.stands = Stands::Asks;
            match result {
                Ok(kept) => {
                    self.made_by.clone_from(&kept.made_by);
                    self.stands = Stands::Ready(kept.into());
                }
                Err(no) => self.refuse(no),
            }
        }
        if let Breath::Weaves(weave) = &self.breath
            && let Some(result) = weave.came_to()
        {
            self.breath = Breath::None;
            match result {
                Ok(woven) => {
                    if woven.made_before {
                        self.play = Some(Play { name: woven.name.clone(), hear: true });
                    }
                    self.breath = Breath::There(woven);
                }
                Err(no) => self.refuse_breath(&no),
            }
        }
    }

    /// The three steps, in the room under the panels, with the one the page is at in color.
    pub(super) fn steps(&self, ui: &Ui, space: Rect) {
        let at = match self.stands {
            Stands::Asks => 0,
            Stands::Listens(_) => 1,
            Stands::Ready(_) => 2,
        };
        let (title, body) = if space.height() < 200.0 { (14.0, 12.0) } else { (19.0, 15.0) };
        let (gap, pad) = (10.0, 12.0);
        let wide = (space.width() - 4.0 * gap) / 3.0;
        let p = ui.painter();
        let cards: [_; 3] = std::array::from_fn(|i| {
            let ink = if i == at { VFD_CYAN } else { SILK_SOFT };
            let (name, says) = STEPS[i];
            let laid = |text: String, size: f32, ink| p.layout(text, FontId::proportional(size), ink, wide - 2.0 * pad);
            (laid(format!("{}   {name}", i + 1), title, ink), laid(says.to_owned(), body, SILK_SOFT))
        });
        let high = cards.iter().map(|(a, b)| a.size().y + 4.0 + b.size().y).fold(0.0, f32::max) + 2.0 * pad;
        if high + 2.0 * gap > space.height() {
            return;
        }
        for (i, (name, says)) in cards.into_iter().enumerate() {
            let corner = space.min + egui::vec2(gap + i as f32 * (wide + gap), gap);
            let edge = if i == at { VFD_CYAN } else { SILK_DIM.gamma_multiply(0.5) };
            p.rect_stroke(Rect::from_min_size(corner, egui::vec2(wide, high)), 4.0, Stroke::new(1.0, edge), StrokeKind::Inside);
            let inside = corner + egui::Vec2::splat(pad);
            let under = inside + egui::vec2(0.0, name.size().y + 4.0);
            p.galley(inside, name, SILK_SOFT);
            p.galley(under, says, SILK_SOFT);
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, store: Option<&Store>) {
        self.poll();
        let back = ui
            .horizontal_wrapped(|ui| {
                ui.colored_label(VFD_CYAN, RichText::new("PLAY THIS SOUND").strong());
                ui.button("Back to the recording").clicked()
            })
            .inner;
        if back {
            self.halt();
            self.open = false;
            return;
        }
        let file = Path::new(&self.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Above the answer, whose end can be out of sight in a small window.
        let again = ui
            .horizontal_wrapped(|ui| {
                ui.strong(file).on_hover_text(&self.path);
                matches!(self.stands, Stands::Ready(_))
                    && ui.button("Make it again under another name").on_hover_text("What is kept stays").clicked()
            })
            .inner;
        if ui.ctx().content_rect().height() < heard_return::LOW {
            // The answer under it fills the least window to its edge.
            ui.spacing_mut().item_spacing.y = 1.5;
            ui.scope(|ui| {
                (ui.spacing_mut().interact_size.y, ui.spacing_mut().button_padding.y) = (15.0, 0.0);
                heard_return::in_brief(ui, signal_path::SMALL, false);
            });
        } else {
            heard_return::button(ui, None);
            heard_return::result(ui, false, true);
            signal_path::show_with_details(ui, "This page makes no sound while it works: it reads the file.");
        }
        if !self.problem.is_empty() {
            ui.colored_label(WARN_ORANGE, &self.problem);
        }
        let Some(store) = store else {
            ui.colored_label(WARN_ORANGE, "The app has no folder to keep sounds in, so it cannot make one.");
            return;
        };
        if again {
            let path = std::mem::take(&mut self.path);
            self.open_on(&path, Some(store));
        }
        match &self.stands {
            Stands::Asks => self.asks(ui, store),
            Stands::Listens(_) => {
                let cancel = ui
                    .horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label("Listening to it");
                        ui.button("Cancel").clicked()
                    })
                    .inner;
                if cancel && self.halt() {
                    self.problem = "Stopped. Nothing was kept.".into();
                }
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            Stands::Ready(kept) => match answer(ui, kept, &self.breath) {
                Some(Press::Play(play)) => self.play = Some(play),
                Some(Press::Breathe(struck)) => self.breathe(ui.ctx(), store, &struck),
                Some(Press::Cancel) if self.halt() => self.problem = "Stopped. No breath was kept.".into(),
                Some(Press::Cancel) | None => {}
            },
        }
        if matches!(self.breath, Breath::Weaves(_)) {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    /// The name, and what starts the fit.
    fn asks(&mut self, ui: &mut Ui, store: &Store) {
        ui.label("The app listens to the recording and finds up to three ways for the synth to play it from any key. Nothing sounds yet.");
        ui.horizontal(|ui| {
            let label = ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(LONGEST).desired_width(f32::INFINITY)).labelled_by(label.id);
        });
        let free = played_sound::free(store, self.name.trim());
        if let Err(no) = &free {
            ui.colored_label(WARN_ORANGE, in_words(self.name.trim(), no));
        }
        let mut press = "Start";
        if let Some(long) = &self.long {
            // No more of a file than this is read, so its own length is not known past it.
            let (length, of) = if long.seconds < f64::from(MAX_READ_S) {
                (format!("{:.1} s long", long.seconds), "")
            } else {
                ("a minute or longer".into(), " of its first minute")
            };
            ui.colored_label(WARN_ORANGE, format!("This recording is {length}. The app takes {MOST_S} s of it at most."));
            level(ui, long);
            ui.label(format!("The loudest {MOST_S} s{of} run from {:.1} to {:.1} s.", long.loudest_from_s, long.loudest_from_s + MOST_S));
            press = "Use this part";
        }
        if ui.add_enabled(free.is_ok(), egui::Button::new(RichText::new(press).strong().color(VFD_CYAN))).clicked() {
            self.start(ui.ctx(), store);
        }
    }
}

#[cfg(test)]
mod tests;
