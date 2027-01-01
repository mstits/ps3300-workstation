//! The page's rows of choices: what there is to play, who says it and how it moves. Each is a word with
//! its choices after it, and a slider where there is a how much.

use super::*;
use ps3300_core::phrase::{KeyedSound, PhraseCharacter};
use ps3300_core::play_sound::Kind;
use ps3300_core::weave;

/// Room for the word before the choices, points: the longest is "Sentences".
const WORD: f32 = 66.0;
const SLIDER: f32 = 84.0;

/// The ways a sound can be played, by the word its name ends in, in the order the page has them.
const WAYS: [&str; 5] = [Kind::Struck.name(), weave::WAY, Kind::Breathed.name(), Kind::Voiced.name(), Kind::Still.name()];

/// Who can say it: the name on the button, the character, and what it is like.
const VOICES: [(&str, Option<PhraseCharacter>, &str); 3] = [
    ("Plain", None, "As it was made"),
    ("Bright", Some(PhraseCharacter::Bright), "Precise. It steps from note to note and has a metallic edge"),
    ("Low", Some(PhraseCharacter::Low), "Fluid. Its melody slides and goes wider, and its color drifts"),
];

/// Whether it is a sentence, and not a sound that was played in.
pub(super) fn is_sentence(l: &Listed) -> bool {
    l.keyed == KeyedSound::default()
}

/// What a key does with it once it runs, moved by `movement` if there is one.
pub(super) fn under_the_hands(l: &Listed, movement: Option<&Movement>) -> String {
    let (rings, held) = (l.keyed.rings, l.keyed.hold.is_some());
    let once = movement.is_some_and(|m| !m.repeats);
    let times = match movement.map_or(0, |m| m.again) {
        0 if rings => return "It rings to its end by itself. Each press strikes it again.".into(),
        0 if held && once => return "Hold the key. Once the movement is over, the sound goes on without it.".into(),
        0 if held => return "Hold the key for as long as you like. Press another to move the pitch.".into(),
        0 => return "Lift the key and it stops. Hold one and press another to move the pitch.".into(),
        _ if !once => "over and over".into(),
        1 => "once".into(),
        n => format!("{n} times"),
    };
    if rings {
        format!("Hold the key and it is struck again {times}.")
    } else if held && once {
        format!("Hold the key and it starts again {times}. Then it goes on without the movement.")
    } else {
        format!("Hold the key and it starts again {times}. Lift it and it stops.")
    }
}

/// How the synth plays the one chosen, for Details.
pub(super) fn on_the_panels(l: Option<&Listed>) -> &'static str {
    match l {
        Some(l) if l.keyed.right_is_noise => "LEFT and CENTER play its pitches, and RIGHT the noise under them.",
        Some(l) if l.keyed.partials => "The panels play its pitches, each at its own level.",
        Some(l) if !l.voice => "CENTER and RIGHT make the noise, and LEFT the low hum under it if there is one.",
        _ => "LEFT and CENTER make the voice and RIGHT makes the noise.",
    }
}

/// The recording a sound came from and the way it is played. One recording is kept once for each way
/// the synth can play it, under its own name and then the way's.
fn recording(l: &Listed) -> (&str, Option<&'static str>) {
    let way = |way: &'static str| Some((l.name.strip_suffix(way)?.strip_suffix(' ')?, Some(way)));
    WAYS.into_iter().find_map(way).unwrap_or((&l.name, None))
}

/// A row: `word`, and what `choices` draws after it. It goes on to another line where the room ends,
/// under the first choice.
fn row(ui: &mut Ui, word: &str, choices: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let size = Vec2::new(WORD, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_size(size);
            ui.label(word);
        });
        ui.horizontal_wrapped(choices);
    });
}

/// A slider from none to all, after its `name`. The two stay on one line. Gives the value it is moved to.
fn how_much(ui: &mut Ui, name: &str, value: f64, on: bool, tip: &str) -> Option<f64> {
    let mut to = value;
    ui.spacing_mut().slider_width = SLIDER;
    let word = egui::WidgetText::from(name).into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body).size().x;
    if ui.available_size_before_wrap().x < word + ui.spacing().item_spacing.x + SLIDER {
        ui.end_row();
        ui.set_row_height(ui.spacing().interact_size.y);
    }
    let label = ui.add_enabled(on, egui::Label::new(name));
    let slider = ui.add_enabled(on, egui::Slider::new(&mut to, 0.0..=1.0).show_value(false));
    slider.on_hover_text(format!("{tip}. It is at {:.0}%", value * 100.0)).labelled_by(label.id);
    (to != value).then_some(to)
}

/// A button of the list: the one it stands for, what it reads and whether that is chosen.
type Choice<'a> = (&'a Listed, &'a str, bool);

/// How a row of the list is drawn.
#[derive(Clone, Copy, Default)]
struct Drawn {
    /// The one chosen is brought into view where the row scrolls.
    bring: bool,
    /// Nothing is chosen, so each is drawn as the button it is: to press one is the first step.
    raised: bool,
}

/// A row of what there is to play with what `then` draws after it, and nothing where there is none. Gives
/// the one pressed.
fn choices<'a>(ui: &mut Ui, word: &str, of: impl IntoIterator<Item = Choice<'a>>, Drawn { bring, raised }: Drawn, then: impl FnOnce(&mut Ui)) -> Option<String> {
    let mut of = of.into_iter().peekable();
    of.peek()?;
    let mut pressed = None;
    row(ui, word, |ui| {
        for (l, text, chosen) in of {
            let framed = chosen || raised && l.says.is_ok();
            let button = ui.add_enabled(l.says.is_ok(), egui::Button::selectable(chosen, text).frame_when_inactive(framed));
            let button = match &l.says {
                Ok(says) => button.on_hover_text(says),
                Err(why) => button.on_disabled_hover_text(format!("It cannot be played. {why}")),
            };
            if chosen && bring {
                // Beside what it brings into view, a scrolling list leaves the space between two lines free.
                // One a single line high would cut the line for it.
                let between = Vec2::new(0.0, ui.spacing().item_spacing.y);
                ui.scroll_to_rect(button.rect.shrink2(between), None);
            }
            if button.clicked() && !chosen {
                pressed = Some(l.name.clone());
            }
        }
        then(ui);
    });
    pressed
}

/// Each recording there is a sound of, with its ways in the order of [`WAYS`].
fn sounds(view: &View) -> Vec<(&str, Vec<&Listed>)> {
    let mut sounds: Vec<(&str, Vec<&Listed>)> = Vec::new();
    for l in view.sentences.iter().filter(|l| l.says.is_ok() && !is_sentence(l)) {
        let name = recording(l).0;
        match sounds.iter_mut().find(|s| s.0 == name) {
            Some(s) => s.1.push(l),
            None => sounds.push((name, vec![l])),
        }
    }
    for s in &mut sounds {
        s.1.sort_by_key(|l| WAYS.iter().position(|w| recording(l).1 == Some(*w)));
    }
    sounds
}

/// Everything there is to play, the sentences and the sounds each in a row of their own. A sound has one
/// button, whatever the ways it can be played. Gives the one pressed.
pub(super) fn list(ui: &mut Ui, view: &View, bring: bool) -> Option<String> {
    let whole = |belongs: fn(&Listed) -> bool| view.sentences.iter().filter(move |l| belongs(l)).map(|l| (l, l.name.as_str(), view.is_chosen(l)));
    let drawn = Drawn { bring, raised: view.row().is_none() };
    let sentence = choices(ui, "Sentences", whole(|l| l.says.is_ok() && is_sentence(l)), drawn, |_| ());
    let sounds = sounds(view);
    if sounds.is_empty() {
        row(ui, "Sounds", |ui| drop(ui.label("None yet. Create, Match a recording makes them.")));
    }
    let named = sounds.iter().map(|(name, ways)| (ways[0], if ways.len() > 1 { *name } else { ways[0].name.as_str() }, ways.iter().any(|l| view.is_chosen(l))));
    let sound = choices(ui, "Sounds", named, drawn, |_| ());
    let broken = choices(ui, "Broken", whole(|l| l.says.is_err()), drawn, |_| ());
    sentence.or(sound).or(broken)
}

/// The strike among the `ways` of a recording, where it can have the app's breath and has none yet.
fn without_a_breath<'a>(ways: &[&'a Listed]) -> Option<&'a Listed> {
    let of = |way: &str| ways.iter().copied().find(|l| recording(l).1 == Some(way));
    of(Kind::Struck.name()).filter(|l| l.keyed.right_is_a_tone() && of(weave::WAY).is_none())
}

/// The ways the sound that is chosen can be played, where it has more than one. After them, with its
/// strike chosen and no breath under that yet, stands the button that puts one there.
pub(super) fn ways(ui: &mut Ui, view: &View, ask: &mut Ask) {
    let Some((_, ways)) = sounds(view).into_iter().find(|(_, ways)| ways.iter().any(|l| view.is_chosen(l))) else { return };
    let strike = without_a_breath(&ways).filter(|l| view.is_chosen(l));
    if ways.len() < 2 && strike.is_none() {
        return;
    }
    let of = ways.into_iter().map(|l| (l, recording(l).1.unwrap_or(&l.name), view.is_chosen(l)));
    let way = choices(ui, "Played as", of, Drawn::default(), |ui| {
        let Some(strike) = strike else { return };
        let button = egui::Button::new(if view.weaves { "Adding a breath…" } else { breath::BUTTON });
        if ui.add_enabled(!view.weaves, button).on_hover_text(breath::TIP).clicked() {
            ask.breathe = Some(strike.name.clone());
        }
    });
    ask.choose = ask.choose.take().or(way);
}

/// Who says it, and how much. Gives the dials as they stand once one is chosen or the slider moved.
pub(super) fn voice(ui: &mut Ui, at: PhraseControls, has_a_voice: bool) -> Option<PhraseControls> {
    let mut to = at;
    row(ui, "Voice", |ui| {
        for (name, who, like) in VOICES {
            let button = ui.add_enabled(has_a_voice, egui::Button::selectable(has_a_voice && at.character == who, name));
            if button.on_hover_text(like).clicked() {
                to.character = who;
            }
        }
        if has_a_voice {
            let tip = "How far it goes from the plain voice";
            to.amount = how_much(ui, "How much", at.amount, at.character.is_some(), tip).unwrap_or(at.amount);
        } else {
            ui.label("This sound has no voice.");
        }
    });
    (to != at).then_some(to)
}

/// How it moves, and how far: one there is, one of a hum the player recorded, or one drawn by hand.
pub(super) fn movement(ui: &mut Ui, view: &View, ask: &mut Ask) {
    row(ui, "Movement", |ui| {
        let none = ui.selectable_label(view.movement.is_none(), "None").on_hover_text("It plays as it was made");
        if none.clicked() && view.movement.is_some() {
            ask.movement = Some(None);
        }
        for m in &view.movements {
            let chosen = view.movement.as_ref() == Some(&m.name);
            let button = ui.add_enabled(m.does.is_ok(), egui::Button::selectable(chosen, m.name.as_str()));
            let button = match &m.does {
                Ok(does) => button.on_hover_text(does),
                Err(why) => button.on_disabled_hover_text(format!("It cannot be played. {why}")),
            };
            if button.clicked() && !chosen {
                ask.movement = Some(Some(m.name.clone()));
            }
        }
        if view.wav != FromWav::NoDialog {
            let says = if view.wav == FromWav::Reads { "Reading it…" } else { "From a WAV…" };
            let button = ui.add_enabled(view.wav == FromWav::Rests, egui::Button::new(says));
            let tip = "Choose a recording of a hum, and this sound moves as the hum did. The recording is not played. \
                       A performance you save with it holds the recording's path";
            ask.from_wav = button.on_hover_text(tip).clicked();
        }
        let tip = if view.movement.is_some() { "Opens this movement in a window, to draw it another way" } else { "Opens a window to draw how a sound moves" };
        ask.draw = ui.button("Draw…").on_hover_text(tip).clicked();
        ask.depth = how_much(ui, "Depth", view.depth, view.movement.is_some(), "How far it moves the sound");
    });
}
