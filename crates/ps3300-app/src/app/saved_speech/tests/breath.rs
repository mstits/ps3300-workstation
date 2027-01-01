//! Make it breathe beside the ways of a strike, on any day after it was kept.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use egui_kittest::kittest::NodeT;
use ps3300_core::phrase::PHRASE_EXTENSION;
use ps3300_core::play_sound::Kind;

use super::own::logged;
use super::rows::{glass, kept, woven};
use super::*;

const BREATHE: &str = "Make it breathe";
const AT_WORK: &str = "Adding a breath…";
/// The toolbar has a button of its own named Glass.
const CUP: &str = "Tin cup";
const STRUCK: &str = "Tin cup struck";
const WOVEN: &str = "Tin cup woven";

impl Page {
    /// With a cup in its folder that was kept two ways, and the strike chosen.
    fn with_a_cup(tag: &str) -> Self {
        let mut p = Self::open(tag);
        for way in [Kind::Voiced, Kind::Struck] {
            p.server.phrases().unwrap().save_new(&format!("{CUP} {}", way.name()), &glass(way)).unwrap();
        }
        p.until("the cup is in the list", |p| p.h.query_by_label(CUP).is_some());
        p.press(CUP);
        assert_eq!(p.chosen(), Some(STRUCK));
        p
    }

    fn chosen(&self) -> Option<&str> {
        self.h.state().stage_switch.sentence()
    }

    fn folder(&self) -> PathBuf {
        self.server.phrases().unwrap().dir().to_owned()
    }

    /// Press the button, `meanwhile` with the work held at its start, then let it go on to its end. Gives
    /// what became of the page.
    fn while_it_weaves<T>(mut self, meanwhile: impl FnOnce(Self) -> T) -> T {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        self.h.state_mut().start.saved.gate = Some(gate.clone());
        self.press(BREATHE);
        assert!(self.h.get_by_label(AT_WORK).accesskit_node().is_disabled(), "it can be pressed twice");
        let left = meanwhile(self);
        // Its thread has the other one until it ends.
        assert_eq!(Arc::strong_count(&gate), 2);
        drop(held);
        assert!(wait_until(|| Arc::strong_count(&gate) == 1, PATIENCE_MS), "it goes on");
        left
    }
}

/// Every file of `folder` with what is in it, half-written ones too.
fn written(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let files = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path());
    files.map(|f| (f.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&f).unwrap())).collect()
}

/// The strike's file is all it takes. The woven sound is in the list and chosen in the frame that takes it
/// up, and a strike that plays goes over to it. What was kept stays as it was.
#[test]
fn a_strike_that_was_kept_before_breathes_and_plays_on_as_the_woven_one() {
    let mut p = Page::with_a_cup("breathes");
    let before = written(&p.folder());
    p.press("Hear it");
    p.until("the strike plays", |p| p.live().is_some_and(|l| l.name == STRUCK));
    p.press(BREATHE);
    p.until("it breathes", |p| p.chosen() == Some(WOVEN));
    assert!(p.h.query_by_label("woven").is_some() && p.h.query_by_label(BREATHE).is_none(), "it is one of the ways now");
    assert!(p.says("Your sound's strike, then a breath for as long as you hold the key"));
    p.until("so does what plays", |p| p.live().is_some_and(|l| l.name == WOVEN));
    let mut after = written(&p.folder());
    assert!(after.remove(&format!("{WOVEN}{PHRASE_EXTENSION}")).is_some());
    assert!(after == before, "a kept sound was changed: {:?}", after.keys());
}

/// A strike is offered one whether it is the only way there is or one of four. The rest are not: another way
/// of the same recording, a strike that has its breath, and a sound that is a strike by its name alone.
#[test]
fn only_a_strike_with_no_breath_under_it_is_offered_one() {
    let cup = kept(&[CUP]);
    let and = |name: &str| [cup.clone(), vec![woven(name)]].concat();
    let one = |way: Kind| cup.iter().find(|l| l.name == format!("{CUP} {}", way.name())).unwrap().clone();
    let misnamed = Listed { name: STRUCK.into(), ..one(Kind::Breathed) };
    let cases = [
        ("one of four ways", cup.clone(), STRUCK, true),
        ("the only way", vec![one(Kind::Struck)], STRUCK, true),
        ("another recording has one", and("Door woven"), STRUCK, true),
        ("another way is chosen", cup.clone(), "Tin cup voiced", false),
        ("a sentence is chosen", cup.clone(), "Black cat", false),
        ("it has one", and(WOVEN), STRUCK, false),
        ("that one is chosen", and(WOVEN), WOVEN, false),
        ("a strike by its name", vec![misnamed], STRUCK, false),
    ];
    let mut h = picture(crate::app::MIN_WINDOW, view(Stands::Idle));
    let mut wrong = Vec::new();
    for (what, sentences, chosen, offered) in cases {
        h.state_mut().start.saved.shown = Some(View { sentences, chosen: Some(chosen.into()), ..view(Stands::Idle) });
        h.run_steps(SETTLE);
        if h.query_by_label(BREATHE).is_some() != offered {
            wrong.push(what);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// In the least window the button is whole and on the line of the ways. It takes no more room while it
/// works, so nothing under it moves for that moment.
#[test]
fn the_button_stands_beside_the_ways_and_nothing_moves_while_it_works() {
    let of = |weaves| View { sentences: kept(&[CUP]), chosen: Some(STRUCK.into()), weaves, ..view(Stands::Idle) };
    let at = |h: &Harness<'static, Ps3300App>, label: &str| h.get_by_label(label).rect();
    let mut h = picture(crate::app::MIN_WINDOW, of(false));
    all_inside(&h, &["struck", "still", BREATHE, "Hear it", "Details"]);
    assert_eq!(at(&h, BREATHE).center().y, at(&h, "still").center().y);
    let hear = at(&h, "Hear it");
    h.state_mut().start.saved.shown = Some(of(true));
    h.run_steps(SETTLE);
    all_inside(&h, &[AT_WORK]);
    assert_eq!((at(&h, AT_WORK).center().y, at(&h, "Hear it")), (at(&h, "still").center().y, hear));
}

/// The breath was asked for, so it is kept beside its strike. What the player went over to stays chosen.
#[test]
fn another_sound_chosen_meanwhile_stays_and_the_breath_is_kept() {
    let mut p = Page::with_a_cup("meanwhile").while_it_weaves(|mut p| {
        p.choose("Black cat");
        p
    });
    p.until("it is taken up", |p| p.h.state().start.saved.weave.is_none());
    assert_eq!(p.chosen(), Some("Black cat"));
    p.choose(CUP);
    p.until("it is one of the ways", |p| p.h.query_by_label("woven").is_some());
    assert!(p.chosen() == Some(STRUCK) && p.h.query_by_label(BREATHE).is_none());
}

/// Nobody has to stay on the page for it. It is taken up as soon as the page is there again.
#[test]
fn a_page_that_is_not_drawn_takes_the_breath_up_when_it_is() {
    for away in ["another page", "Stage"] {
        let mut p = Page::with_a_cup("away").while_it_weaves(|mut p| {
            match away {
                "Stage" => p.h.state_mut().stage = true,
                _ => p.press("Sing or speak"),
            }
            p.h.run_steps(SETTLE);
            assert!(p.h.query_by_label(AT_WORK).is_none(), "{away}");
            p
        });
        assert!(written(&p.folder()).contains_key(&format!("{WOVEN}{PHRASE_EXTENSION}")), "{away} ended it");
        p.h.run_steps(SETTLE);
        assert_eq!(p.chosen(), Some(STRUCK), "{away}");
        if std::mem::take(&mut p.h.state_mut().stage) {
            p.h.run_steps(SETTLE);
        } else {
            p.press("Play from the keys");
        }
        assert_eq!(p.chosen(), Some(WOVEN), "{away}");
    }
}

/// Play it and Hear it in Find a Sound open the page anew at another sound, and a closed app has nobody to
/// tell. Neither leaves a file that nobody waits for.
#[test]
fn a_sound_opened_from_find_a_sound_and_the_app_closing_end_it() {
    for how in ["a sound opened", "the app closing"] {
        let p = Page::with_a_cup("ends");
        let (folder, before) = (p.folder(), written(&p.folder()));
        let ((_window, _dir), log) = p.while_it_weaves(|mut p| {
            logged(move || {
                if how == "a sound opened" {
                    p.h.state_mut().start.show_sentence();
                    p.h.run_steps(SETTLE);
                    assert!(p.h.query_by_label(BREATHE).is_some(), "it can be asked for again");
                }
                let Page { h, _dir, .. } = p;
                ((how == "a sound opened").then_some(h), _dir)
            })
        });
        assert_eq!(log.matches("was ended before it").count(), 1, "{how}: {log}");
        assert_eq!(written(&folder).keys().collect::<Vec<_>>(), before.keys().collect::<Vec<_>>(), "{how}");
    }
}

/// The page says what is in the way and what to do, and the strike stays chosen with its button.
#[test]
fn a_breath_that_was_not_kept_is_said_on_the_page() {
    let refused = |p: Page, spoil: &dyn Fn(), says: &str| {
        let mut p = p.while_it_weaves(|p| {
            spoil();
            p
        });
        p.until(says, |p| p.says(says));
        assert_eq!(p.chosen(), Some(STRUCK), "{says}");
        p
    };
    let p = Page::with_a_cup("refused");
    let folder = p.folder();
    let file = |name: &str| folder.join(format!("{name}{PHRASE_EXTENSION}"));
    let damaged = "There is a sound called “Tin cup woven” already, and the app cannot read it. Make it again under another name.";
    let p = refused(p, &|| std::fs::write(file(WOVEN), "{").unwrap(), damaged);
    std::fs::remove_file(file(WOVEN)).unwrap();
    let open = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    let p = refused(p, &|| open(0o500), "The breath was not kept: ");
    open(0o700);
    assert!(p.says("Press Hear it to hear the sound without one."));
    let gone = "The sound “Tin cup struck” is not there any more. Make it again under another name.";
    refused(p, &|| std::fs::remove_file(file(STRUCK)).unwrap(), gone);
}
