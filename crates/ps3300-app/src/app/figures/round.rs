//! The two round figures, the tape and the rings, drawn from fixed states: as a picture, and as lists
//! of shapes that are counted and measured.

use eframe::egui::{LayerId, Rect, Stroke};
use egui_kittest::Harness;

use super::states::{self, ALL, State};
use super::*;
use crate::app::panel_pen::tests::drawn;

/// The half sides a figure is drawn at: the least there is, the face's place in the smallest window and
/// in the launch one, and larger.
const HALF_SIDES: [f32; 5] = [110.0, 121.5, 170.0, 284.0, 380.0];

// A test makes a handful of them.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum Round {
    Tape(LoopLook),
    Rings(RingsLook),
}

fn draw(look: &Round, pen: &Pen, r: f32) {
    match look {
        Round::Tape(look) => tape(pen, r, look),
        Round::Rings(look) => rings(pen, r, look),
    }
}

/// Both in each of their states, small and large.
#[test]
fn snapshot_figures_round() {
    let (small, large, gap) = (340.0, 568.0, 14.0);
    let size = Vec2::new(4.0 * (large + gap) + gap, 2.0 * (small + large) + 5.0 * gap);
    let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu().build_ui(move |ui| {
        let painter = ui.ctx().layer_painter(LayerId::background());
        painter.rect_filled(Rect::from_min_size(Pos2::ZERO, size), 0.0, Color32::from_rgb(12, 12, 13));
        let pen = Pen { painter, origin: Pos2::ZERO, ps: 1.0, s: 0.66, dx: 0.0, dy: 0.0, overview: false };
        let mut top = gap;
        for side in [small, large] {
            for of in [|at| Round::Tape(states::tape(at)), |at| Round::Rings(states::rings(at))] {
                for (i, at) in ALL.into_iter().enumerate() {
                    let x = gap + i as f32 * (large + gap);
                    pen.painter.rect_filled(pen.rect(x, top, x + side, top + side), 0.0, PANEL);
                    draw(&of(at), &pen.at(x + side / 2.0, top + side / 2.0), side / 2.0);
                }
                top += side + gap;
            }
        }
    });
    h.run_steps(3);
    h.snapshot("figures_round");
}

/// The shapes of `look` at half side `r`, its middle at (r, r).
fn shapes(look: &Round, r: f32) -> Vec<Shape> {
    drawn(Vec2::splat(2.0 * r), 1.0, 0.86, |pen| draw(look, &pen.at(r, r), r))
}

/// Every look the tests go through.
fn every_look() -> Vec<(String, Round)> {
    let mut looks: Vec<_> = ALL.iter().map(|&at| (format!("LOOP {at:?}"), Round::Tape(states::tape(at)))).collect();
    looks.extend(ALL.map(|at| (format!("RINGS {at:?}"), Round::Rings(states::rings(at)))));
    looks.extend((0..12).map(|note| {
        let all = RingsLook { sounds: [std::array::from_fn(|n| n == note); 3], ..Default::default() };
        (format!("RINGS note {note}"), Round::Rings(all))
    }));
    looks.extend([0.25, 0.7, 1.3, 3.0, 7.9, 12.0, 24.0, 59.9, 60.0].map(|length| {
        (format!("LOOP of {length} s"), Round::Tape(LoopLook { length, on: true, layers: vec![vec![(0.0, 1.0)]; looper::MAX_LAYERS], ..Default::default() }))
    }));
    looks
}

/// A line of text: its words, its size and the box its letters fill.
fn words(shapes: &[Shape]) -> Vec<(String, f32, Rect)> {
    let text = shapes.iter().filter_map(|shape| if let Shape::Text(text) = shape { Some(text) } else { None });
    text.map(|text| {
        let px = text.galley.job.sections[0].format.font_id.size;
        let line = Rect::from_min_size(text.pos, text.galley.size());
        (text.galley.text().to_owned(), px, Rect::from_center_size(line.center(), Vec2::new(line.width(), 0.72 * px)))
    })
    .collect()
}

/// Every straight line: its ends and its stroke.
fn lines(shapes: &[Shape]) -> Vec<([Pos2; 2], Stroke)> {
    shapes.iter().filter_map(|shape| if let Shape::LineSegment { points, stroke } = shape { Some((*points, *stroke)) } else { None }).collect()
}

/// Text is on no other text, inside the figure's square, and never too small.
#[test]
fn the_figures_lettering_is_readable_and_clear() {
    for r in HALF_SIDES {
        let page = Rect::from_min_size(Pos2::ZERO, Vec2::splat(2.0 * r));
        for (name, look) in every_look() {
            let words = words(&shapes(&look, r));
            assert!(!words.is_empty(), "{name} at {r} prints nothing");
            for (i, (word, px, at)) in words.iter().enumerate() {
                assert!(*px >= FLOOR - 0.01, "{name} at {r}: {word} is {px} points");
                assert!(page.expand(0.5).contains_rect(*at), "{name} at {r}: {word} leaves the figure, {at:?}");
                for (other, _, beside) in &words[..i] {
                    assert!(!at.intersects(*beside), "{name} at {r}: {word} is on {other}");
                }
            }
        }
    }
}

/// No line or disc of a figure is outside its square.
#[test]
fn a_figure_keeps_to_its_square() {
    for r in HALF_SIDES {
        let page = Rect::from_min_size(Pos2::ZERO, Vec2::splat(2.0 * r)).expand(0.5);
        for (name, look) in every_look() {
            for shape in shapes(&look, r).iter().filter(|shape| !matches!(shape, Shape::Text(_))) {
                assert!(page.contains_rect(shape.visual_bounding_rect()), "{name} at {r}: {shape:?}");
            }
        }
    }
}

/// The tape's bar is one line and the last thing drawn, so no layer lies under a body.
#[test]
fn the_tapes_bar_is_a_line_over_everything() {
    for at in ALL {
        let shapes = shapes(&Round::Tape(states::tape(at)), 232.0);
        let Some(Shape::LineSegment { points, stroke }) = shapes.last() else { panic!("last is {:?}", shapes.last()) };
        assert!([POINTER, REST].contains(&stroke.color), "{at:?}");
        assert!(points[0].distance(points[1]) > 100.0, "from the middle to the edge: {points:?}");
    }
}

/// The loop's numbers are seconds and it says so, and says when there is no loop, not once one records.
#[test]
fn the_loop_names_its_unit_and_says_when_it_is_empty() {
    let says = |look: LoopLook, what: &str| words(&shapes(&Round::Tape(look), 380.0)).iter().any(|w| w.0 == what);
    assert!(says(LoopLook::default(), "NO LOOP YET") && says(LoopLook::default(), "SECONDS"));
    for at in [State::Quiet, State::Typical, State::Extreme] {
        let look = states::tape(at);
        assert!(says(look.clone(), "SECONDS") && !says(look, "NO LOOP YET"), "{at:?}");
    }
    assert!(!says(LoopLook { take: Some((0.0, 0.5)), ..Default::default() }, "NO LOOP YET"), "the first take records");
}

/// The bars stand on their notes in the order asked for, and lean by the root of their cents.
#[test]
fn a_generators_bar_stands_on_its_note_and_leans_by_its_cents() {
    let bar = |order, cents| {
        let mut look = RingsLook { order, ..Default::default() };
        look.cents[0][7] = cents;
        look.sounds[0][7] = true;
        let ([a, b], _) = lines(&shapes(&Round::Rings(look), 380.0)).into_iter().find(|(_, stroke)| stroke.color == POINTER && stroke.width > 10.0).unwrap();
        let (middle, along) = (a.lerp(b, 0.5) - Pos2::new(380.0, 380.0), b - a);
        let deg = |v: Vec2| v.x.atan2(-v.y).to_degrees().rem_euclid(360.0);
        (deg(middle), deg(along))
    };
    let near = |(at, along): (f32, f32), expected: (f32, f32)| assert!((at - expected.0).abs() < 0.1 && (along - expected.1).abs() < 0.1, "({at}, {along}), not {expected:?}");
    near(bar(NoteOrder::Semitones, 0.0), (210.0, 210.0));
    near(bar(NoteOrder::Fifths, 0.0), (30.0, 30.0));
    near(bar(NoteOrder::Semitones, 2.0), (210.0, 219.0));
    near(bar(NoteOrder::Semitones, -50.0), (210.0, 165.0));
    near(bar(NoteOrder::Semitones, 80.0), (210.0, 255.0));
}
