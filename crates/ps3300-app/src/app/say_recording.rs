//! Say a recording: a sentence of the player's own, from the page with the saved ones. The player chooses
//! a WAV, marks up to 4 s of it, names it and presses Learn it. The sentence is then in the list, chosen.
//!
//! Which recordings there are to choose from, and the work itself, is `ps3300_mcp::plan_tools`. This page
//! sounds nothing and moves no control. It holds the one sentence it is learning ([`Learning`]): Cancel
//! ends that, and so does the window closing, which drops it. Back, another tab and a closed Start window
//! leave it at work, and the page says how it went when it is next drawn. The folders and the recording
//! are read on threads of their own, and what one brings to a page that has closed is dropped.
//!
//! A WAV of the player's comes from the system's dialog, wherever it lies. The input folder of Settings
//! serves too, but every program connected to the app can read what is in that, so the page sends nobody
//! there who has a dialog.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use ps3300_core::phrase::{NAME_MAX, Store};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::plan_tools::{Learning, MOST_S, Offered, Recording, SAYS_MAX, Step, name_is_free};

use super::stage_switch::Stands;
use super::*;

/// How soon the folders are looked at again while the page is open.
const LOOK: Duration = Duration::from_secs(2);
/// How soon the page is drawn again while a sentence is being learned.
const MOVES: Duration = Duration::from_millis(100);
/// Heights of the list and of the picture of the level, points.
const LIST: f32 = 92.0;
const LEVEL: f32 = 46.0;
/// How many steps of level the picture has.
const STEPS: usize = 240;
/// The shortest part that can be marked, s.
const LEAST: f64 = 0.1;
/// The least width at which the way in fits beside the heading, points.
const BESIDE: f32 = 440.0;

/// A recording that was read, and its level from start to end.
struct Heard {
    recording: Recording,
    level: Vec<f32>,
}

/// What became of the last one, for the player who was on another page.
enum News {
    /// `asks`: another sentence was being said then, so this one waits to be chosen.
    Learned { name: String, asks: bool },
    Failed(String),
}

/// What the window keeps of the page between frames.
#[derive(Default)]
pub(super) struct SayRecording {
    open: bool,
    /// What there is to choose from, once the folders were looked at.
    offered: Option<Vec<Offered>>,
    looks: Option<Receiver<Vec<Offered>>>,
    looked: Option<Instant>,
    /// The dialog, while it is open.
    picks: Option<Receiver<PathBuf>>,
    /// What was last chosen there. The list has it first.
    picked: Option<PathBuf>,
    chosen: Option<PathBuf>,
    reads: Option<Receiver<Result<Heard, String>>>,
    heard: Option<Heard>,
    /// From and to, s.
    part: [f64; 2],
    /// Where the drag over the picture began, s.
    anchor: f64,
    name: String,
    /// The name the page came up with, which another choice may replace.
    proposed: String,
    says: String,
    learning: Option<Learning>,
    /// Why it cannot go on, or how the last one ended, in words.
    problem: String,
    news: Option<News>,
    /// How much of the next line's end the way in stands on, points.
    pub(super) takes: f32,
}

/// Do `work` for the disk on a thread of its own. The page is drawn again when its answer is there.
fn aside<T: Send + 'static>(ctx: &egui::Context, work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tell, answer) = mpsc::channel();
    let ctx = ctx.clone();
    let reads = std::thread::Builder::new().name("say-a-recording".into()).spawn(move || {
        let _ = tell.send(work());
        ctx.request_repaint();
    });
    if let Err(e) = reads {
        tracing::warn!("Say a recording has no thread to read on: {e}");
    }
    answer
}

/// A name for the recording at `path` that no sentence has: the file's own, or "Sentence".
fn proposed(path: &Path, store: &Store) -> String {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let plain: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || "-_".contains(c) { c } else { ' ' }).collect();
    let words = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let words = if words.is_empty() { "Sentence" } else { words.as_str() };
    let numbered = |n: usize| {
        let number = if n > 1 { format!(" {n}") } else { String::new() };
        let room: String = words.chars().take(NAME_MAX - number.len()).collect();
        format!("{}{number}", room.trim_end())
    };
    (1..100).map(numbered).find(|name| name_is_free(store, name).is_ok()).unwrap_or_else(|| numbered(1))
}

fn length(seconds: f64) -> String {
    let whole = seconds.round() as u64;
    if whole < 60 { format!("{seconds:.1} s") } else { format!("{}:{:02} min", whole / 60, whole % 60) }
}

/// The part from `from` as near to `to` as it can be marked in a recording of `seconds`.
fn marked([from, to]: [f64; 2], seconds: f64) -> [f64; 2] {
    let long = (to - from).clamp(LEAST, MOST_S).min(seconds);
    let from = from.clamp(0.0, seconds - long);
    [from, from + long]
}

/// The part that a drag from `anchor` to `now` goes over, s. It stops growing at [`MOST_S`].
fn dragged(anchor: f64, now: f64) -> [f64; 2] {
    let now = now.clamp(anchor - MOST_S, anchor + MOST_S);
    [anchor.min(now), anchor.max(now)]
}

/// How to choose a recording of one's own, where the list has none: it is `empty`, or without an input
/// `folder` it has the app's own only. A system without a `dialog` leaves the folder as the one way.
fn none_of_ones_own(empty: bool, folder: bool, dialog: bool) -> Option<String> {
    if folder && !empty {
        return None;
    }
    let there = if empty { "There is no recording to choose yet." } else { "These are the ones the app recorded from the synth." };
    Some(match (dialog, folder) {
        (true, _) => format!("{there} Press Choose a WAV… for one of your own."),
        (false, true) => "There is no WAV in your input folder yet. Put one there, and it is listed here.".into(),
        (false, false) => format!(
            "{there} For one of your own, put the WAV in a new folder by itself. Press Settings above, open Files and assistants, \
             then Input folder…, and allow that folder. Until you quit, any program connected to the app can read what is in it."
        ),
    })
}

/// The level of the recording from its start to its end, with the marked part in colour. A drag over it
/// marks another part, and a click brings the part there.
fn picture(ui: &mut Ui, heard: &Heard, part: &mut [f64; 2], anchor: &mut f64) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LEVEL), Sense::click_and_drag());
    let seconds = heard.recording.seconds();
    let at = |x: f32| f64::from(((x - rect.left()) / rect.width()).clamp(0.0, 1.0)) * seconds;
    let pointer = response.interact_pointer_pos().map(|p| at(p.x));
    if response.drag_started() {
        *anchor = ui.input(|i| i.pointer.press_origin()).map(|p| at(p.x)).or(pointer).unwrap_or_default();
    }
    if let Some(now) = pointer {
        if response.dragged() {
            *part = marked(dragged(*anchor, now), seconds);
        } else if response.clicked() {
            let half = 0.5 * (part[1] - part[0]);
            *part = marked([now - half, now + half], seconds);
        }
    }

    let x = |s: f64| rect.left() + rect.width() * (s / seconds) as f32;
    let draw = ui.painter_at(rect);
    draw.rect_filled(rect, 3.0, Color32::from_gray(16));
    draw.rect_filled(Rect::from_x_y_ranges(x(part[0])..=x(part[1]), rect.y_range()), 0.0, Color32::from_gray(40));
    let step = rect.width() / heard.level.len().max(1) as f32;
    for (i, level) in heard.level.iter().enumerate() {
        let mid = rect.left() + step * (i as f32 + 0.5);
        let color = if (part[0]..part[1]).contains(&at(mid)) { VFD_CYAN } else { SILK_DIM };
        let half = (0.5 * (LEVEL - 8.0) * level).max(0.5);
        draw.vline(mid, rect.center().y - half..=rect.center().y + half, (step * 0.8, color));
    }
    let says = format!("Level of the recording, with {:.2} to {:.2} s marked", part[0], part[1]);
    response.widget_info(|| WidgetInfo::labeled(Role::Image, true, &says));
    response.on_hover_cursor(egui::CursorIcon::Text);
}

/// A field of one line behind what it is for. The fields of a form stand under each other.
fn field(ui: &mut Ui, what: &str, text: &mut String, most: usize, hint: &str) {
    ui.horizontal(|ui| {
        let left = ui.cursor().left();
        let label = ui.label(what);
        ui.add_space(left + 84.0 - ui.cursor().left());
        ui.add(egui::TextEdit::singleline(text).char_limit(most).hint_text(hint.to_owned()).desired_width(f32::INFINITY)).labelled_by(label.id);
    });
}

impl SayRecording {
    /// See how far the work is. Gives the name of a sentence that was just kept, and is then as new.
    fn follow(&mut self) -> Option<String> {
        let learning = self.learning.as_ref()?;
        match learning.now() {
            Step::Works { .. } => return None,
            Step::Kept(kept) => {
                *self = Self::default();
                return Some(kept.name);
            }
            Step::Stopped => self.problem = "Stopped. Nothing was kept.".into(),
            Step::Failed(why) => {
                self.news = (!self.open).then(|| News::Failed(format!("“{}” was not learned. {why}", learning.name())));
                self.problem = why;
            }
        }
        self.learning = None;
        None
    }

    /// Take up what the threads found, and look at the folders again when it is time.
    fn look(&mut self, ctx: &egui::Context, server: &Ps3300McpServer) {
        match self.looks.as_ref().map(Receiver::try_recv) {
            Some(Err(TryRecvError::Empty)) => {}
            Some(found) => {
                (self.looks, self.looked) = (None, Some(Instant::now()));
                self.offered = Some(found.unwrap_or_default());
            }
            None if self.looked.is_none_or(|at| at.elapsed() >= LOOK) => {
                let server = server.clone();
                self.looks = Some(aside(ctx, move || server.recordings_to_say()));
            }
            None => {}
        }
        ctx.request_repaint_after(LOOK);
        let heard = match self.reads.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Err(TryRecvError::Disconnected)) => Err("The app could not read it: choose it again, or another one.".into()),
            Some(Ok(heard)) => heard,
        };
        self.reads = None;
        match heard {
            Ok(heard) => {
                self.part = heard.recording.loudest();
                self.heard = Some(heard);
            }
            Err(why) => self.problem = why,
        }
    }

    /// Take up what was chosen in the dialog. One that was cancelled changes nothing.
    fn pick(&mut self, ctx: &egui::Context, server: &Ps3300McpServer, store: &Store) {
        match self.picks.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => {}
            Some(Err(TryRecvError::Disconnected)) => self.picks = None,
            Some(Ok(path)) => {
                (self.picks, self.picked) = (None, Some(path.clone()));
                self.choose(ctx, server, store, path);
            }
        }
    }

    fn choose(&mut self, ctx: &egui::Context, server: &Ps3300McpServer, store: &Store, path: PathBuf) {
        let (from, file, picked) = (server.clone(), path.clone(), self.picked.as_ref() == Some(&path));
        self.reads = Some(aside(ctx, move || {
            let recording = if picked { from.recording_picked(&file) } else { from.recording_to_say(&file) }?;
            Ok(Heard { level: recording.level(STEPS), recording })
        }));
        if self.name.trim().is_empty() || self.name == self.proposed {
            self.proposed = proposed(&path, store);
            self.name.clone_from(&self.proposed);
        }
        (self.heard, self.chosen) = (None, Some(path));
        self.problem.clear();
    }

    /// The recordings there are. Gives the one that was pressed.
    fn list(&self, ui: &mut Ui, folder: bool, dialog: bool) -> Option<PathBuf> {
        let Some(offered) = &self.offered else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Looking for recordings");
            });
            return None;
        };
        let mut pressed = None;
        egui::ScrollArea::vertical().id_salt("recordings to say").max_height(LIST).show(ui, |ui| {
            let mut row = |path: &PathBuf, name: &str, long: String| {
                let chosen = self.chosen.as_ref() == Some(path);
                let row = egui::Button::selectable(chosen, name).right_text(RichText::new(long).color(SILK_DIM)).truncate();
                let row = ui.add_sized([ui.available_width(), ui.spacing().interact_size.y], row).on_hover_text(path.display().to_string());
                if row.clicked() && !chosen {
                    pressed = Some(path.clone());
                }
            };
            if let Some(path) = self.picked.as_ref().filter(|path| offered.iter().all(|one| one.path != **path)) {
                row(path, &path.file_stem().unwrap_or_default().to_string_lossy(), String::new());
            }
            for one in offered {
                let long = length(one.seconds);
                row(&one.path, &one.name, if one.own { format!("from the synth, {long}") } else { long });
            }
        });
        if self.chosen.is_none() && let Some(says) = none_of_ones_own(offered.is_empty(), folder, dialog) {
            ui.label(says);
        }
        pressed
    }

    /// The chosen recording: its level, the part of it to learn, and what to call that.
    fn form(&mut self, ui: &mut Ui, server: &Ps3300McpServer, store: &Store) {
        let Some(heard) = &self.heard else {
            if self.reads.is_some() {
                ui.label("Reading it");
            }
            return;
        };
        let seconds = heard.recording.seconds();
        picture(ui, heard, &mut self.part, &mut self.anchor);
        ui.horizontal_wrapped(|ui| {
            let mut part = self.part;
            let [from, to] = &mut part;
            for (what, at) in [("From", from), ("to", to)] {
                let label = ui.label(what);
                ui.add(egui::DragValue::new(at).range(0.0..=seconds).speed(0.01).fixed_decimals(2).suffix(" s")).labelled_by(label.id);
            }
            if part != self.part {
                self.part = marked(part, seconds);
            }
            let whole = if heard.recording.is_cut() { "its first minute".into() } else { length(seconds) };
            ui.label(format!("of {whole}. Drag over the picture to mark up to {MOST_S} s."));
        });
        field(ui, "Name", &mut self.name, NAME_MAX, "");
        field(ui, "What it says", &mut self.says, SAYS_MAX, "Optional");
        let free = name_is_free(store, self.name.trim());
        if let Err(why) = &free {
            ui.colored_label(WARN_ORANGE, why);
        }
        let press = egui::Button::new(RichText::new("Learn it").strong().color(if free.is_ok() { VFD_CYAN } else { SILK_DIM }));
        let pressed = ui.horizontal(|ui| {
            let pressed = ui.add_enabled(free.is_ok(), press).clicked();
            ui.small("Programs connected to the app, such as an assistant, can read its name and what it says.\nA performance you save with it holds the recording's path.");
            pressed
        });
        if pressed.inner {
            self.problem.clear();
            match server.learn_sentence(&heard.recording, self.part, &self.name, &self.says) {
                Ok(learning) => self.learning = Some(learning),
                Err(why) => self.problem = why,
            }
        }
    }

    fn show(&mut self, ui: &mut Ui, server: &Ps3300McpServer) {
        self.look(ui.ctx(), server);
        let low = ui.ctx().content_rect().height() < heard_return::LOW;
        let back = ui.horizontal(|ui| {
            ui.heading("Say a recording");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let back = ui.button("Back").clicked();
                // The form fills the least window, so the path has the rest of this line there.
                if low {
                    signal_path::row(ui, signal_path::SMALL, false);
                }
                back
            })
            .inner
        });
        if back.inner {
            if self.learning.is_none() {
                *self = Self::default();
            }
            self.open = false;
            return;
        }
        if let Some(learning) = &self.learning {
            at_work(ui, learning);
            return;
        }
        ui.label("Choose a WAV of someone speaking. The app works out how the synth can say it. Nothing plays, and the app neither keeps nor sends the recording.");
        if !low {
            signal_path::show_with_details(ui, "");
        }
        let Some(store) = server.phrases() else {
            ui.colored_label(WARN_ORANGE, "The app has no folder to keep sentences in, so it cannot learn one.");
            return;
        };
        self.pick(ui.ctx(), server, store);
        ui.add_space(4.0);
        if let Some(path) = self.list(ui, server.hub().agent_input_folder().is_some(), pick_file::HAS_DIALOG) {
            self.choose(ui.ctx(), server, store, path);
        }
        ui.horizontal(|ui| {
            if pick_file::HAS_DIALOG && ui.add_enabled(self.picks.is_none(), egui::Button::new("Choose a WAV…")).clicked() {
                self.picks = pick_file::wav(ui.ctx(), "Choose a WAV of someone speaking. An audio editor can save another recording as WAV.");
                if self.picks.is_none() {
                    self.problem = "The app could not open the dialog to choose a file in.".into();
                }
            }
            ui.vertical(|ui| {
                ui.small("A voice memo or an MP3 has to be saved as a WAV first, in an audio editor.");
                ui.small("Takes from the microphone are private, so they are not listed.");
            });
        });
        self.form(ui, server, store);
        if !self.problem.is_empty() {
            ui.colored_label(WARN_ORANGE, &self.problem);
        }
    }
}

/// How far the sentence is, and the way to end it.
fn at_work(ui: &mut Ui, learning: &Learning) {
    let Step::Works { doing, done } = learning.now() else { return };
    ui.add_space(4.0);
    ui.label(RichText::new(format!("Learning “{}”", learning.name())).size(17.0).color(SILK_SOFT));
    ui.add(egui::ProgressBar::new(done).desired_height(6.0));
    ui.horizontal(|ui| {
        let ends = learning.is_halted();
        if ui.add_enabled(!ends, egui::Button::new("Cancel")).clicked() {
            learning.halt();
        }
        ui.colored_label(VFD_CYAN, if ends { "Stopping".into() } else { format!("{doing}, {:.0}%", done * 100.0) });
    });
    ui.add_space(4.0);
    ui.label("You can play meanwhile or leave this page. It joins the list when it is done.");
    ui.ctx().request_repaint_after(MOVES);
}

impl Ps3300App {
    /// The page, while it is open: true, and it stands for the whole tab. Otherwise the way in, on the
    /// line of the heading that is drawn next, and how the last one went.
    pub(super) fn say_a_recording(&mut self, ui: &mut Ui) -> bool {
        let Some(server) = &self.guard_server else { return false };
        let page = &mut self.start.recording;
        let kept = page.follow();
        if page.open {
            page.show(ui, server);
            return true;
        }
        if let Some(name) = kept {
            // The list looks at its folder once a second. This one is wanted in it now.
            self.stage_switch.sentences(Instant::now() + Duration::from_secs(1));
            let asks = matches!(self.stage_switch.sentence_stands(), Stands::Starting | Stands::Runs(_));
            if !asks {
                self.choose_learned(&name);
            }
            self.start.recording.news.get_or_insert(News::Learned { name, asks });
        }
        self.recording_news(ui);
        self.way_in(ui);
        false
    }

    fn choose_learned(&mut self, name: &str) {
        if let Err(why) = self.stage_switch.choose_sentence(name) {
            self.start.recording.news = Some(News::Failed(format!("“{name}” is learned, and could not be chosen. {why}")));
        }
    }

    /// A line until it is of no more use: the sentence was heard, or another was chosen.
    fn recording_news(&mut self, ui: &mut Ui) {
        let (name, asks) = match &self.start.recording.news {
            None => return,
            Some(News::Failed(why)) => {
                ui.colored_label(WARN_ORANGE, why);
                return;
            }
            Some(News::Learned { name, asks }) => (name.clone(), *asks),
        };
        let chosen = self.stage_switch.sentence() == Some(name.as_str());
        if chosen && self.stage_switch.sentence_stands() == Stands::Idle {
            ui.colored_label(VFD_CYAN, format!("“{name}” is learned and chosen. Press Hear it."));
        } else if asks && !chosen {
            let choose = ui.horizontal(|ui| {
                ui.colored_label(VFD_CYAN, format!("“{name}” is learned."));
                ui.button("Choose it").clicked()
            });
            if choose.inner {
                self.choose_learned(&name);
            }
        } else {
            self.start.recording.news = None;
        }
    }

    /// Where the player's own sentences and sounds lie, which is where one is renamed or thrown away.
    pub(super) fn own_files(&mut self, ui: &mut Ui) {
        let Some(store) = self.guard_server.as_ref().and_then(Ps3300McpServer::phrases) else { return };
        let show = ui.horizontal_wrapped(|ui| {
            ui.label("Each sentence or sound of your own is a file. Rename the file to rename it here, or delete the file to remove it.");
            ui.button("Show files").on_hover_text(store.dir().display().to_string()).clicked()
        });
        if show.inner && let Err(why) = recorder::show_folder(store.dir()) {
            self.start.recording.news = Some(News::Failed(why));
        }
    }

    fn way_in(&mut self, ui: &mut Ui) {
        let page = &mut self.start.recording;
        let text = match page.learning.as_ref().map(Learning::now) {
            Some(Step::Works { done, .. }) => {
                ui.ctx().request_repaint_after(MOVES);
                format!("Learning, {:.0}%", done * 100.0)
            }
            _ => "Say a recording".into(),
        };
        let right = egui::Layout::right_to_left(egui::Align::Center);
        let button = |ui: &mut Ui| ui.button(text).on_hover_text("Make a sentence of your own from a WAV");
        let line = Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
        page.takes = 0.0;
        let pressed = if line.x < BESIDE {
            ui.allocate_ui_with_layout(line, right, button).inner
        } else {
            // It takes no room of its own: the heading goes on this line too.
            let button = button(&mut ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(ui.cursor().min, line)).layout(right)));
            page.takes = button.rect.width() + ui.spacing().item_spacing.x;
            button
        };
        if pressed.clicked() {
            (page.open, page.news) = (true, None);
        }
    }
}

#[cfg(test)]
mod tests;
