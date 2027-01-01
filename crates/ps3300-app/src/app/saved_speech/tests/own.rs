//! From a WAV… and Draw… in the Movement row. The dialog is the system's, so a test hands in the file
//! where the dialog would.

use std::path::PathBuf;
use std::sync::mpsc;

use egui_kittest::kittest::NodeT;
use ps3300_core::expression::{self, Expression};
use ps3300_mcp::played_sound::{self, NoMovement};

use super::*;

/// Three hummed notes of 0.8 s each, the second 4 semitones over the first and the third 7.
pub(in crate::app) fn hum() -> Vec<f32> {
    let mut phase = 0.0f32;
    let step = |n: u32| {
        let (note, into) = ((n / 19_200) as usize, (n % 19_200) as f32 / 24_000.0);
        phase += std::f32::consts::TAU * 196.0 * ([0.0f32, 4.0, 7.0][note] / 12.0).exp2() / 24_000.0;
        let swell = (into / 0.1).min(1.0) * ((0.8 - into) / 0.1).min(1.0);
        0.2 * swell * (1..=6).map(|k| (k as f32 * phase).sin() / k as f32).sum::<f32>()
    };
    (0..57_600).map(step).collect()
}

/// What `f` gives, and what this thread logged meanwhile. With a second dispatch registered beside its own
/// a line that a parallel test's thread met first, with nobody to tell, is kept too.
pub(in crate::app) fn logged<T>(f: impl FnOnce() -> T) -> (T, String) {
    struct Lines(mpsc::Sender<Vec<u8>>);
    impl std::io::Write for Lines {
        fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.send(line.to_vec());
            Ok(line.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let (to, lines) = mpsc::channel();
    let log = tracing_subscriber::fmt().with_ansi(false).with_writer(move || Lines(to.clone())).finish();
    let gives = tracing::subscriber::with_default(log, f);
    (gives, String::from_utf8(lines.try_iter().flatten().collect()).unwrap())
}

impl Page {
    /// Where a file of the player's is, named `name`.
    fn file(&self, name: &str) -> PathBuf {
        std::fs::create_dir_all(&self._dir.0).unwrap();
        self._dir.0.join(name)
    }

    /// As after a press on From a WAV…, with the dialog open. What is sent is the file chosen in it.
    fn dialog(&mut self) -> mpsc::Sender<PathBuf> {
        let (chosen, dialog) = mpsc::channel();
        self.h.state_mut().start.saved.own = Own::Chooses(dialog);
        self.h.step();
        chosen
    }

    /// As once a file is chosen. What is sent is what is read in it.
    fn reading(&mut self) -> mpsc::Sender<Result<Expression, NoMovement>> {
        let (tell, answer) = mpsc::channel();
        self.h.state_mut().start.saved.own = Own::Reads("hum.wav".into(), answer);
        self.h.step();
        assert!(self.h.get_by_label("Reading it…").accesskit_node().is_disabled() && !self.says("From a WAV…"));
        tell
    }

    fn movement(&self) -> Option<&str> {
        self.h.state().stage_switch.movement()
    }

    /// The movements there are beside the app's own.
    fn kept(&self) -> Vec<String> {
        self.server.expressions().unwrap().names()
    }
}

/// The hum's own movement, as an assistant would have it of the same file, is kept, chosen and played,
/// and the file is not. The next one gets a name of its own.
#[test]
fn a_hum_in_a_wav_becomes_a_movement_that_goes_with_the_sound() {
    let mut p = Page::open("own");
    let wav = p.file("my secret song.wav");
    ps3300_audio::wav::write_mono(&wav, &hum(), 24_000).unwrap();
    p.press("Black cat");
    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    for name in ["My movement", "My movement 2"] {
        let chosen = p.dialog();
        assert!(p.h.get_by_label("From a WAV…").accesskit_node().is_disabled(), "a second dialog");
        chosen.send(wav.clone()).unwrap();
        p.until("it is chosen", |p| p.movement() == Some(name));
        p.h.run_steps(SETTLE);
        assert!(p.h.query_by_label(name).is_some() && !p.h.get_by_label("From a WAV…").accesskit_node().is_disabled());
        let run = p.h.state().stage_switch.run().unwrap().to_owned();
        p.until("the sound moves by it", |p| p.server.job_json(&run).is_some_and(|j| j["live"]["gesture"]["name"] == name));
    }
    assert_eq!(p.kept(), ["My movement", "My movement 2"]);
    let kept = p.server.expressions().unwrap();
    assert_eq!(kept.load("My movement").unwrap().unwrap(), played_sound::movement_of(&wav, "My movement").unwrap());
    let written: String = kept.files().iter().map(|f| std::fs::read_to_string(kept.dir().join(format!("{}{}", f.0, expression::EXPRESSION_EXTENSION))).unwrap()).collect();
    assert!(written.contains("a recording") && !written.contains("secret"), "{written}");
}

/// A performance with such a movement holds the path of the WAV it was read from. A name that is free again
/// goes to the next one read, and the recording of the one that had it before does not go with it.
#[test]
fn a_performance_with_a_movement_from_a_wav_knows_its_recording() {
    let mut p = Page::open("own-take");
    let server = p.server.clone();
    let take = || {
        let moves = serde_json::json!({ "name": "moves", "gesture": { "expression": "My movement" } });
        let kept = server.expressions().unwrap().clone();
        let files = ps3300_core::policy::Files { expressions: Some(&kept), ..Default::default() };
        let moves = ps3300_core::policy::Policy::from_json_with_files(&moves, files).unwrap();
        server.take_of(Some(&moves), &HardwarePatch::default())
    };
    let mut wrong = Vec::new();
    for file in ["first.wav", "second.wav"] {
        let wav = p.file(file);
        ps3300_audio::wav::write_mono(&wav, &hum(), 24_000).unwrap();
        p.dialog().send(wav.clone()).unwrap();
        p.until("it is chosen", |p| p.movement() == Some("My movement"));
        let holds = take();
        if holds.as_ref() != Some(&wav) {
            wrong.push((file, holds));
        }
        p.press("None");
        let kept = p.server.expressions().unwrap();
        std::fs::remove_file(kept.dir().join(format!("My movement{}", expression::EXPRESSION_EXTENSION))).unwrap();
        // As one an assistant had read under that name.
        server.movement_came_from("My movement", "/elsewhere/older.wav".as_ref());
    }
    assert_eq!(wrong, []);
}

/// A dialog that is cancelled leaves all as it was. So does a movement pressed while a file is read: what
/// comes of that one after it does not take its place. Nor does it wait for a page that is not drawn.
#[test]
fn a_reading_ends_with_the_dialog_or_with_another_movement_and_waits_for_the_page() {
    let mut p = Page::open("own-ends");
    drop(p.dialog());
    p.h.run_steps(2);
    assert!(!p.h.get_by_label("From a WAV…").accesskit_node().is_disabled() && p.h.state().start.saved.said.is_none());

    let read = || Ok((*expression::find("Rising hum", None).unwrap()).clone()).map(|e| Expression { name: "Mine".into(), ..e });
    let late = p.reading();
    let ((), log) = logged(|| p.press("Breathe"));
    assert!(late.send(read()).is_err(), "nobody waits for it");
    assert!(log.contains("the movement from a WAV was given up: another movement was chosen"), "{log}");
    p.h.run_steps(SETTLE);
    assert_eq!((p.movement(), p.kept()), (Some("Breathe"), vec![]));

    let away = p.reading();
    p.press("Sing or speak");
    away.send(read()).unwrap();
    p.h.run_steps(SETTLE);
    assert!(p.kept().is_empty(), "the page keeps it");
    p.press("Play from the keys");
    assert_eq!((p.movement(), p.kept()), (Some("Mine"), vec!["Mine".to_owned()]));
}

/// Opening another sound's page from Find a Sound takes the movement off, and ends the dialog and a
/// reading with it. The log says so, for whoever asks where the movement went.
#[test]
fn a_sound_opened_from_find_a_sound_ends_a_reading_and_the_log_says_so() {
    for how in ["the dialog is open", "it is read"] {
        let mut p = Page::open("own-opened");
        let (listens, log) = logged(|| {
            let open =|p: &mut Page| p.h.state_mut().start.show_sentence();
            if how == "it is read" {
                let late = p.reading();
                open(&mut p);
                late.send(Err(NoMovement::TooLong)).is_ok()
            } else {
                let chosen = p.dialog();
                open(&mut p);
                chosen.send("hum.wav".into()).is_ok()
            }
        });
        p.h.run_steps(SETTLE);
        assert!(!listens && p.kept().is_empty() && p.says("From a WAV…"), "{how}");
        assert_eq!(log.matches("the movement from a WAV was given up").count(), 1, "{how}: {log}");
    }
}

/// A file with no movement in it leaves the one chosen, and the page says what to choose.
#[test]
fn a_file_with_no_movement_in_it_leaves_the_one_there_is() {
    let mut p = Page::open("own-none");
    p.press("Breathe");
    let torn = p.file("torn.wav");
    std::fs::write(&torn, "no sound").unwrap();
    p.dialog().send(torn).unwrap();
    p.until("it says so", |p| p.says("The app cannot read this file. Save it again as a WAV of 16, 24 or 32 bits, up to 256 MB."));
    for (no, says) in [
        (NoMovement::TooLong, "This recording is a minute long or longer. Choose a shorter one."),
        (NoMovement::Still("it holds nothing".into()), "The app hears nothing in this recording that moves. Choose one with a hum in it."),
    ] {
        p.reading().send(Err(no)).unwrap();
        p.until(says, |p| p.says(says));
    }
    // A thread that is gone has no answer.
    drop(p.reading());
    p.until("it can be tried again", |p| p.says("The app cannot read this file.") && p.says("From a WAV…"));
    assert_eq!((p.movement(), p.kept()), (Some("Breathe"), vec![]));
}

/// The window for drawing opens at the movement chosen, and with none chosen as it was left. Of the app's
/// two, the hum is the one that has a pitch to draw.
#[test]
fn draw_opens_the_movement_chosen_in_its_own_window() {
    let mut p = Page::open("own-draw");
    assert!(!p.h.state().movement.open);
    for (chosen, a_hum) in [("Breathe", false), ("Rising hum", true), ("Breathe", false), ("None", false)] {
        p.press(chosen);
        p.press("Draw…");
        assert!(std::mem::take(&mut p.h.state_mut().movement.open), "{chosen}");
        assert_eq!((p.says("Loudness over time"), p.says("Pitch over time")), (true, a_hum), "{chosen}");
        assert_eq!(p.movement(), Some(chosen).filter(|&c| c != "None"));
        p.h.run_steps(SETTLE);
        assert!(!p.says("Loudness over time"), "it is shut for the next one");
    }
}
