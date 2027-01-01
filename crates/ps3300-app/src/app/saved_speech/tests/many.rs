//! Few recordings and many: what plays the one chosen stays inside the page, and that one is in view.

use egui_kittest::kittest::NodeT;

use super::rows::kept;
use super::*;

/// The page with `n` recordings kept four ways each, the one numbered `at` chosen and breathing.
fn of(n: usize, at: usize) -> View {
    let names: Vec<String> = (1..=n).map(|n| format!("Recording {n}")).collect();
    let sentences = kept(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let chosen = if n > 0 { format!("Recording {at} struck") } else { "Black cat".into() };
    View { sentences, chosen: Some(chosen), movement: Some("Breathe".into()), ..view(Stands::Runs(saying())) }
}

/// The recordings whose buttons the page shows whole, between the words over the list and the ways under
/// it.
fn in_view(h: &Harness<'static, Ps3300App>) -> Vec<String> {
    let (over, under) = (h.get_by_label_contains("Nothing plays until").rect().bottom(), h.get_by_label("Played as").rect().top());
    let inside = |r: Rect| r.top() >= over && r.bottom() <= under;
    h.query_all_by_label_contains("Recording ").filter(|n| inside(n.rect())).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn hear_it_stop_and_every_dial_are_inside_with_any_number_of_recordings() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        for n in [0, 1, 3, 20, 60] {
            let mut h = picture(size, of(n, 1));
            if n == 20 {
                h.snapshot(format!("play_page_many{tail}"));
                snapshots.extend(h.take_snapshot_results());
            }
            all_inside(&h, &["Hear it", "Stop", "Melody", "Speed", "Body size", "Breath", "Plain", "None", "Depth", "Details"]);
        }
    }
}

/// A line that the page has to say takes its room from the list, down to a last line. The button of the
/// one that is chosen is drawn from its top to its bottom all the same.
#[test]
fn the_one_chosen_is_drawn_whole_in_the_shortest_list() {
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for lines in 0..=5 {
            let quiet = |panel: &&str| format!("{panel}'s volume holds the whole voice down. Turn it up to make it louder.");
            let held_down = ["LEFT", "CENTER", "RIGHT", "LEFT", "CENTER"][..lines].iter().map(quiet).collect();
            let view = View { held_down, ..of(60, 47) };
            let mut h = picture(size, view.clone());
            assert!(lines < 5 || lines_in_view(&h, &view) == 1, "the list is down to its last line at {size:?}");
            let (image, fill) = (h.render().unwrap(), h.ctx.global_style().visuals.selection.bg_fill.to_array());
            // How high the button of a chosen one is drawn, seen left of its name, where it is one colour.
            let drawn = |label| {
                let button = h.get_by_label(label).rect();
                let (x, height) = ((button.left() + 3.0) as u32, button.top() as u32..button.bottom().ceil() as u32);
                height.filter(|&y| image.get_pixel(x, y).0 == fill).count()
            };
            // The way it is played stands under the list, where nothing cuts it.
            let (chosen, whole) = (drawn("Recording 47"), drawn("struck"));
            assert!(whole > 12 && chosen == whole, "with {lines} lines more at {size:?}: {chosen} of {whole} points");
        }
    }
}

/// How many lines of the list the page shows whole. The way to Say a recording stands on the line over it.
fn lines_in_view(h: &Harness<'static, Ps3300App>, view: &View) -> usize {
    let (over, under) = (h.get_by_label("Say a recording").rect().center().y + 8.0, h.get_by_label("Played as").rect().top());
    let names = view.sentences.iter().map(|l| l.name.strip_suffix(" struck").unwrap_or(&l.name));
    let at: std::collections::BTreeSet<i32> =
        names.filter_map(|name| h.query_by_label(name)).map(|n| n.rect()).filter(|r| r.top() >= over && r.bottom() <= under).map(|r| r.top().round() as i32).collect();
    at.len()
}

/// With a sound chosen, the sentences over it and more sounds under it are in view, before Hear it and while
/// it plays. Seen failing with the page as it was: two lines in the opening window and one in the least.
#[test]
fn three_lines_of_the_list_are_in_view_with_a_sound_chosen() {
    let mut short = Vec::new();
    for (size, window) in [(crate::app::DEFAULT_WINDOW, "opening"), (crate::app::MIN_WINDOW, "least")] {
        for (stands, state) in [(Stands::Idle, "idle"), (Stands::Runs(saying()), "playing")] {
            for way in ["struck", "voiced"] {
                let view = View { stands: stands.clone(), chosen: Some(format!("Recording 1 {way}")), ..of(20, 1) };
                let h = picture(size, view.clone());
                all_inside(&h, &["Hear it", "Melody", "Breath", "Plain", "None", "Depth", "Details"]);
                let lines = lines_in_view(&h, &view);
                if lines < 3 || h.query_by_label("Black cat").is_none() {
                    short.push(format!("{window} window, {state}, {way}: {lines}"));
                }
            }
        }
    }
    assert!(short.is_empty(), "lines in view: {short:#?}");
}

/// What a volume that is all the way down is told by.
fn shut(panel: &str) -> String {
    crate::app::stage_switch::all_the_way_down(panel)
}

/// A page with one thing to tell keeps its three lines too. Seen failing with the hint under the dials drawn
/// beside it: two lines after a refusal, and one in the least window with a volume down.
#[test]
fn three_lines_are_in_view_with_one_thing_to_tell() {
    let idle = View { stands: Stands::Idle, ..of(20, 1) };
    let refused = "Stopped: the synth went away. Connect it and press Hear it again";
    let back = |back, kept| View { came_back: Some((back, kept)), ..idle.clone() };
    let not = NotReady { why: "Mute Call first, so that nobody on a call hears this.".into(), mute_call: true, ..Default::default() };
    let left = vec![ps3300_core::keep::Pin::Panel(0)];
    let says = [
        ("after a refusal", View { problem: Some(refused.into()), ..idle.clone() }),
        ("stopped by itself", View { problem: Some(refused.into()), ..back(CameBack::Exactly, false) }),
        ("stopped by itself and rounded", View { problem: Some(refused.into()), ..back(CameBack::Rounded, false) }),
        ("after Stop with a moved control", back(CameBack::Exactly, true)),
        ("after a rounded return", back(CameBack::Rounded, false)),
        ("after a rounded return with a moved control", back(CameBack::Rounded, true)),
        ("after a return it could not check", back(CameBack::Unknown, false)),
        ("with Call open", View { ready: Err(not), ..idle.clone() }),
        ("idle with a volume down", View { held_down: vec![shut("CENTER")], ..idle.clone() }),
        ("playing with a volume down", View { held_down: vec![shut("CENTER")], ..of(20, 1) }),
        ("playing with LEFT kept and a volume down", View { kept: left, held_down: vec![shut("CENTER")], ..of(20, 1) }),
        ("after a late one", View { timing: Some(late::BUSY), ..idle.clone() }),
        ("after Stop of a late one", View { timing: Some(late::BUSY), ..back(CameBack::Exactly, false) }),
        ("between two sayings, the last one late", View { timing: Some(late::BUSY), ..of(20, 1) }),
    ];
    let mut short = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for (when, view) in &says {
            let h = picture(size, view.clone());
            all_inside(&h, &["Hear it", "Melody", "Breath", "Plain", "None", "Depth", "Details"]);
            let lines = lines_in_view(&h, view);
            if lines < 3 {
                short.push(format!("{size:?} {when}: {lines}"));
            }
        }
    }
    assert!(short.is_empty(), "lines in view: {short:#?}");
}

/// Check the sound can be pressed with this page open, and what it says stands until Close. The list keeps its
/// three lines, and Hear it and Stop their place, from before the press to after Close. Seen failing with it
/// said at the top of the window as on the other pages: one line in the least window and Hear it 10 points
/// away.
#[test]
fn what_a_sound_check_says_takes_no_line_of_the_list_and_moves_nothing() {
    use crate::app::heard_return::tests::{SAYINGS, say};
    let idle = View { stands: Stands::Idle, ..of(20, 1) };
    let pages = [
        ("idle", idle.clone()),
        ("after Stop", View { came_back: Some((CameBack::Exactly, false)), ..idle }),
        ("playing", of(20, 1)),
        ("ending", View { stands: Stands::Rests { keys: true }, ..of(20, 1) }),
    ];
    let mut wrong = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for (when, view) in &pages {
            // The page as it opens with a check's result there already, and one that is open as the check starts.
            for already in [true, false] {
                // One that ends has played before.
                let ends = matches!(view.stands, Stands::Rests { .. });
                let mut h = picture(size, if ends { of(20, 1) } else { view.clone() });
                h.state_mut().start.saved.shown = Some(view.clone());
                h.run_steps(SETTLE);
                let hear = h.get_by_label("Hear it").rect();
                if already {
                    h.get_by_label("Sing or speak").click();
                    h.run_steps(SETTLE);
                    say(h.state_mut(), Some("all heard"));
                    h.run_steps(SETTLE);
                    h.get_by_label("Play from the keys").click();
                    h.run_steps(SETTLE);
                }
                for what in SAYINGS.map(Some).into_iter().chain([None]) {
                    say(h.state_mut(), what);
                    h.run_steps(SETTLE);
                    let closes = h.query_all_by_label("Close").count();
                    assert_eq!(closes, usize::from(what.is_some_and(|w| w != "runs")), "{what:?} is said once");
                    all_inside(&h, &["Hear it", "Say a recording", "Melody", "Breath", "Plain", "None", "Depth", "Details"]);
                    let (lines, by) = (lines_in_view(&h, view), h.get_by_label("Hear it").rect().top() - hear.top());
                    if lines < 3 || by != 0.0 {
                        wrong.push(format!("{size:?} {when}, {what:?}, there already: {already}: {lines} lines, Hear it moved by {by}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Whether the text drawn at `at` ends in "…" for want of room.
fn is_cut(h: &Harness<'static, Ps3300App>, at: Rect) -> bool {
    fn cut(shape: &egui::Shape, at: Rect) -> bool {
        match shape {
            egui::Shape::Vec(all) => all.iter().any(|s| cut(s, at)),
            egui::Shape::Text(t) => t.galley.elided && at.contains(t.visual_bounding_rect().center()),
            _ => false,
        }
    }
    h.output().shapes.iter().any(|s| cut(&s.shape, at))
}

/// The line has what was found or what to do now, clear of the button at its end. Show all has the rest under
/// it, and Close gives the line back. Seen failing with the line as wide as the page: it ran under the button.
#[test]
fn a_sound_check_is_read_whole_with_show_all_and_closed_on_the_page() {
    use crate::app::heard_return::tests::{SAYINGS, say};
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let mut h = picture(size, View { stands: Stands::Idle, ..of(20, 1) });
        let way_in = h.get_by_label("Say a recording").rect();
        for what in &SAYINGS[..4] {
            say(h.state_mut(), Some(what));
            h.run_steps(SETTLE);
            let line = h.get_by_label_contains(if *what == "runs" { "Waiting for quiet." } else { " came back" }).rect();
            assert!(line.right() < way_in.left() && way_in.y_range().contains(line.center().y), "{what}: {line:?} and {way_in:?}");
            assert!(*what == "one off" || !is_cut(&h, line), "{what} is cut at {size:?}");
        }
        assert!(h.query_by_label("The app hears the PS-3300.").is_none());
        h.get_by_label("Show all").click();
        h.run_steps(SETTLE);
        all_inside(&h, &["Checked at 14:02.", "RIGHT: heard.", "The app hears the PS-3300.", "Show less", "Hear it"]);
        h.get_by_label("Show less").click();
        h.run_steps(SETTLE);
        assert!(h.query_by_label("The app hears the PS-3300.").is_none());
        say(h.state_mut(), None);
        h.run_steps(SETTLE);
        assert!(h.query_by_label_contains("Nothing plays until Hear it").is_some());
    }
}

/// A volume turned down on the synth is told while the sentence plays, and Stop stays where it is, for two of
/// them as well. Seen failing with the hint under the dials drawn beside them: Stop went up 24 points in the
/// opening window and 44 in the least.
#[test]
fn a_volume_turned_down_while_it_plays_leaves_stop_in_its_place() {
    let mut moved = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let mut h = picture(size, of(20, 1));
        let stop = h.get_by_label("Stop").rect();
        for panels in [&["CENTER"][..], &["LEFT", "CENTER"], &[]] {
            h.state_mut().start.saved.shown = Some(View { held_down: panels.iter().map(|p| shut(p)).collect(), ..of(20, 1) });
            h.run_steps(SETTLE);
            assert_eq!(h.query_all_by_label_contains("volume is all the way down").count(), panels.len());
            let by = h.get_by_label("Stop").rect().top() - stop.top();
            if by != 0.0 {
                moved.push(format!("{size:?} with {panels:?} down: Stop moved by {by}"));
            }
        }
    }
    assert!(moved.is_empty(), "{moved:#?}");
}

/// A sentence that was late says so once it is over, with the run still there, and the next one takes the
/// line away. Stop stays where it is for both. Seen failing with the line not counted among what there is to
/// tell: Stop went up 24 points in the opening window and 22 in the least.
#[test]
fn the_line_of_a_late_sentence_leaves_stop_in_its_place() {
    let mut moved = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let mut h = picture(size, of(20, 1));
        let stop = h.get_by_label("Stop").rect();
        for timing in [Some(late::BUSY), None] {
            h.state_mut().start.saved.shown = Some(View { timing, ..of(20, 1) });
            h.run_steps(SETTLE);
            assert_eq!(h.query_by_label("Say it again").or_else(|| h.query_by_label("Play it again")).is_some(), timing.is_some());
            let by = h.get_by_label("Stop").rect().top() - stop.top();
            if by != 0.0 {
                moved.push(format!("{size:?}, late: {}: Stop moved by {by}", timing.is_some()));
            }
        }
    }
    assert!(moved.is_empty(), "{moved:#?}");
}

/// The mouse is on Hear it as it is pressed and near Stop for all that follows, so neither moves until the
/// player's own sound is back. A line that goes away at the press leaves its room free. Seen failing with the
/// page as it was: Hear it went down 24 points at the press, and Stop moved as the sentence began.
#[test]
fn hear_it_and_stop_stand_still_from_the_press_to_the_end() {
    let idle = View { stands: Stands::Idle, ..of(20, 1) };
    let lines = ["LEFT", "CENTER"].map(shut);
    let before = [
        ("for the first time", idle.clone()),
        ("again", View { came_back: Some((CameBack::Exactly, false)), ..idle.clone() }),
        ("after a rounded return", View { came_back: Some((CameBack::Rounded, true)), ..idle.clone() }),
        ("after a refusal", View { problem: Some("Stopped: the synth went away. Connect it and press Hear it again".into()), ..idle.clone() }),
        ("after a late one", View { timing: Some(late::BUSY), ..idle.clone() }),
        ("with lines to read", View { held_down: lines.into(), ..idle }),
    ];
    let mut moved = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for (when, before) in &before {
            let mut h = picture(size, before.clone());
            let at = |h: &Harness<'static, Ps3300App>, label: &str| h.get_by_label(label).rect();
            let (hear, mut stop) = (at(&h, "Hear it"), None);
            for (state, stands) in [("starts", Stands::Starting), ("plays", Stands::Runs(saying())), ("ends", Stands::Rests { keys: true })] {
                let stops = !matches!(stands, Stands::Rests { .. });
                h.state_mut().start.saved.shown = Some(View { stands, ..of(20, 1) });
                h.run_steps(SETTLE);
                if at(&h, "Hear it") != hear {
                    moved.push(format!("{size:?} pressed {when}: Hear it moved by {} as it {state}", at(&h, "Hear it").top() - hear.top()));
                }
                if stops && *stop.get_or_insert(at(&h, "Stop")) != at(&h, "Stop") {
                    moved.push(format!("{size:?} pressed {when}: Stop moved as it {state}"));
                }
            }
        }
    }
    assert!(moved.is_empty(), "{moved:#?}");
}

/// Play it in Find a Sound opens the page at a sound that can stand far down the list. It is in view, and
/// so is another one that is chosen after it. A taller window shows more of the list.
#[test]
fn the_list_shows_the_one_chosen_and_all_there_is_room_for() {
    let mut h = picture(crate::app::DEFAULT_WINDOW, of(60, 47));
    let few = in_view(&h);
    assert!(few.contains(&"Recording 47".into()), "{few:?}");
    h.state_mut().start.saved.shown = Some(of(60, 2));
    h.run_steps(SETTLE);
    assert!(in_view(&h).contains(&"Recording 2".into()), "{:?}", in_view(&h));

    let page = |h: &Harness<'static, Ps3300App>| h.ctx.memory(|m| m.area_rect(egui::Id::unique(Some("Start here")))).unwrap();
    let corner = page(&h).right_bottom() - Vec2::splat(3.0);
    h.hover_at(corner);
    h.step();
    h.drag_at(corner);
    h.step();
    for by in [40.0, 80.0, 120.0] {
        h.hover_at(corner + Vec2::new(0.0, by));
        h.run_steps(2);
    }
    h.drop_at(corner + Vec2::new(0.0, 120.0));
    h.run_steps(SETTLE);
    let more = in_view(&h);
    assert!(more.len() > few.len() && more.contains(&"Recording 2".into()), "{few:?}, then {more:?} in {:?}", page(&h));
    all_inside(&h, &["Hear it", "Stop", "Melody", "Depth", "Details"]);
}
