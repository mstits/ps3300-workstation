//! Property tests for the Scala parser and the octave fold (`ps3300_core::scala`), and the plant
//! from a replica (`scripts/replicas/scala_hang.py`): one `inf` pitch line in a
//! twelve-note file pinned a server thread in the fold's loops.

mod props;

use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use ps3300_core::scala::{MAX_DEGREE_CENTS, ScalaError, Scale, TRIM_RANGE_CENTS, parse_root_note};
use props::{Prop, ascii, unit, wide};

/// Every call here answers in well under a millisecond; one still running after this hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// The replica's file: twelve pitches ending on 2/1, with `bad` as the fifth (`scl` in
/// scala_hang.py).
fn replica(bad: &str) -> String {
    let pitches = ["100.0", "200.0", "300.0", "400.0", bad, "600.0", "700.0", "800.0", "900.0", "1000.0", "1100.0", "2/1"];
    format!("review\n12\n{}\n", pitches.join("\n"))
}

/// The replica's `inf` file, and the other lines that are no finite pitch of a sane size,
/// are refused, and the parse and fold set_microtuning runs answer in time. Seen failing with the
/// fix switched off: the `inf` file gave no answer in 5 s.
#[test]
fn a_scala_file_with_an_inf_degree_is_refused_in_time() {
    let out_of_range = ["inf", "+inf", "infinity", "Infinity", "nan", "NaN", "1.0e300", "-1.0e300", "1e400/1", "1/1e400", "120000.5"];
    for bad in out_of_range.into_iter().chain(["-inf", "0/1", "1/0"]) {
        let text = replica(bad);
        let answer = props::within(LIMIT, move || Scale::parse(&text).map(|s| s.temperament_offsets(0)))
            .unwrap_or_else(|| panic!("{bad:?}: no answer in {LIMIT:?}: the parse or the octave fold hangs"));
        let want = if out_of_range.contains(&bad) { ScalaError::OutOfRange(bad.into()) } else { ScalaError::BadPitch(bad.into()) };
        assert_eq!(answer, Err(want), "{bad:?} is no pitch the pots can be set from");
    }
    let edge = Scale::parse(&replica("120000.0")).expect("a degree of exactly 100 octaves is kept");
    assert_eq!(edge.cents[4], MAX_DEGREE_CENTS);
}

/// The fold: a scale built in code rather than parsed, holding a degree the old loops
/// never folded (`inf`, and 1e300, which taking 1200 from leaves unchanged), still folds in time
/// onto finite offsets inside the pots' range, on the twelve-note path and the nearest-pitch path.
/// Seen failing with the loops put back: the `inf` scale gave no answer in 5 s.
#[test]
fn degrees_of_any_size_fold_onto_the_pots_in_time() {
    for huge in [f64::INFINITY, 1e300, -1e300, f64::NEG_INFINITY, f64::NAN, 1e17, -7.5e15] {
        for notes in [12usize, 13] {
            let mut cents: Vec<f64> = (1..=notes).map(|k| 1200.0 * k as f64 / notes as f64).collect();
            cents[4] = huge;
            let scale = Scale { description: format!("{huge} in {notes}"), cents };
            let offsets = props::within(LIMIT, move || scale.temperament_offsets(0))
                .unwrap_or_else(|| panic!("{huge} in a {notes}-note scale: no answer in {LIMIT:?}: the octave fold hangs"));
            assert!(offsets.iter().all(|c| c.is_finite() && f64::from(c.abs()) <= TRIM_RANGE_CENTS), "{huge} in {notes}: {offsets:?}");
        }
    }
}

/// Text that is mostly a Scala file: a description (sometimes left out), a count (sometimes
/// wrong), pitch lines drawn from cents, ratios, integers, the float words `inf` and `nan`, values
/// past any range and junk, with comments, blank lines, CRLF and trailing text. About two cases
/// in five are twelve pitches ending on the octave, the shape that sends a file down the
/// twelve-note path the replica hung on.
fn scl_text() -> impl Strategy<Value = String> {
    let twelve = (vec((prop::bool::weighted(0.85), pitch_token()), 12), select(vec!["2/1", "1200.0", "2", "1200.000"])).prop_map(|(drawn, octave)| {
        let mut p: Vec<String> = drawn.into_iter().enumerate().map(|(k, (plain, t))| if plain { format!("{}.0", 100 * (k + 1)) } else { t }).collect();
        p[11] = octave.to_string();
        p
    });
    let pitches = prop_oneof![2 => twelve, 3 => vec(pitch_token(), 0..=30)];
    let description = prop::option::weighted(0.85, prop_oneof![1 => Just(String::new()), 1 => (0usize..=40).prop_map(|n| n.to_string()), 2 => ascii(0x20, 20)]);
    let count = prop_oneof![
        1 => (0usize..=40).prop_map(|n| Some(n.to_string())),
        1 => select(vec!["", "x", "-1", "18446744073709551615", "99999999999999999999", "12.0", " 12 notes"]).prop_map(|s| Some(s.to_string())),
        8 => Just(None),
    ];
    // Per pitch line: a comment before it, a blank line before it, a lead, and a tail.
    let line = (prop::bool::weighted(0.1), prop::bool::weighted(0.05), prop::bool::weighted(0.2), prop_oneof![1 => Just(" ! trailing"), 1 => Just("\tcents"), 6 => Just("")]);
    (pitches, description, count, prop::bool::weighted(0.2)).prop_flat_map(move |(pitches, description, count, crlf)| {
        let n = pitches.len();
        (Just((pitches, description, count, crlf)), vec(line.clone(), n))
    })
    .prop_map(|((pitches, description, count, crlf), decor)| {
        let mut lines: Vec<String> = description.into_iter().collect();
        lines.push(count.unwrap_or_else(|| pitches.len().to_string()));
        for (p, (comment, blank, lead, tail)) in pitches.iter().zip(decor) {
            if comment {
                lines.push("! a comment".into());
            }
            if blank {
                lines.push(String::new());
            }
            lines.push(format!("{}{p}{tail}", if lead { " \t" } else { "" }));
        }
        lines.join(if crlf { "\r\n" } else { "\n" })
    })
}

fn pitch_token() -> impl Strategy<Value = String> + Clone {
    prop_oneof![
        3 => (1usize..=6, unit(), -3i32..=6).prop_map(|(d, u, e)| format!("{:.*}", d, (u * 2.0 - 1.0) * 10f64.powi(e))),
        1 => (-9i64..=9, 0u64..1000, -400i32..=400).prop_map(|(a, b, e)| format!("{a}.{b}e{e}")),
        1 => (wide(63), wide(63)).prop_map(|(a, b)| format!("{a}/{b}")),
        1 => (1i64..=64, 1i64..=64).prop_map(|(a, b)| format!("{a}/{b}")),
        1 => wide(40).prop_map(|v| v.to_string()),
        1 => (1i64..=9, 0i32..=400, 1i64..=9).prop_map(|(a, e, b)| format!("{a}e{e}/{b}")),
        2 => select(vec![
            "inf", "-inf", "+inf", "infinity", "Infinity", "nan", "NaN", "-nan", "inf/1", "1/inf", "nan/1", "1e400/1",
            "1/1e400", "0/1", "1/0", "-0.0", "0.0", ".", "/", "1/", "/1", "3/2/1", "abc", "120000.0", "-120000.0",
            "120000.0000001", "1e308/1e-308", "1.0e300", "-1.0e300",
        ])
        .prop_map(String::from),
    ]
}

fn pots_in_range(off: &[f32; 12]) -> bool {
    off.iter().all(|c| c.is_finite() && f64::from(c.abs()) <= TRIM_RANGE_CENTS)
}

/// Any text parses or is refused in time; the fold set_microtuning runs on a
/// parsed scale answers in time with every offset finite and inside the pots' range; every degree
/// kept is finite and within `MAX_DEGREE_CENTS`; and a split onto the panels keeps its offsets in
/// range. 20,000 cases.
///
/// Seen failing, with `tests/proptest-regressions/scala_props.txt` as committed. Its seeds replay
/// before any new case, whatever `PS3300_PROP_SEED` says, so they decide what a plant shows first:
/// - The refusal of an out-of-range degree off and the old loops back, and only the parse
///   refusal off: a saved seed fails first, and shrinking stops at proptest's limit (four steps a
///   case, 80,000) at `B~~<:lv\n1\n1e31/6 ! trailing`, a degree of 120,473.77 cents that passed
///   the parse. On new draws alone (the file moved aside), both shrink to `1\n1e34/5 ! trailing`,
///   132,748.35 cents.
/// - The hang. The fold runs before the degree check, so it shows only where an infinite degree
///   reaches the twelve-note path first. With non-finite degrees let through (finite ones past
///   the limit still refused) and the old loops put back, the default seed and seeds 1 to 8 all
///   gave no answer in 5 s on the same saved case, a twelve-note file whose first degree is
///   `inf/1`. On new draws alone, 6 of seeds 1 to 8 hung (1, 2, 4, 5, 6 and 7), seed 1 on a
///   twelve-note file whose ninth degree is the ratio 1e308/1e-308; the default seed and seeds 3
///   and 8 failed on an infinite degree that passed the parse instead.
#[test]
fn any_scala_text_parses_or_is_refused_in_time() {
    props::check_in_time(Prop::new(file!(), "scala parse", 0x5CA1_A001, 20_000), LIMIT, scl_text, |text: &String| {
        let Ok(scale) = Scale::parse(text) else { return Ok(()) };
        for root in [0u8, 5, 11] {
            let off = scale.temperament_offsets(root);
            if !pots_in_range(&off) {
                return Err(format!("root {root} folds to {off:?}"));
            }
        }
        if let Some(c) = scale.cents.iter().find(|c| !c.is_finite() || c.abs() > MAX_DEGREE_CENTS) {
            return Err(format!("the degree {c} passed the parse"));
        }
        for n in [12, 24, 36] {
            if let Ok(split) = scale.split_across_panels(n) {
                if !split.targets(7).iter().all(pots_in_range) {
                    return Err(format!("the {n}-note split targets {:?}", split.targets(7)));
                }
                for key in [0u8, 59, 60, 61, 127] {
                    let (panel, played) = split.route(60, key);
                    if usize::from(panel) >= split.panels() || played > 127 {
                        return Err(format!("key {key} routes to panel {panel} key {played}"));
                    }
                }
            }
        }
        Ok(())
    });
}

/// One scale and the text a tuning file would hold for it.
#[derive(Debug)]
struct Written {
    text: String,
    description: String,
    /// Each pitch line's token as written.
    tokens: Vec<String>,
}

fn written_scale() -> impl Strategy<Value = Written> {
    let token = prop_oneof![
        (1usize..=6, unit(), 0i32..=5).prop_map(|(d, u, e)| format!("{:.*}", d, (u * 2.0 - 1.0) * 10f64.powi(e))),
        (1..=i64::from(i32::MAX), 1..=i64::from(i32::MAX)).prop_map(|(a, b)| format!("{a}/{b}")),
        (1i64..=1 << 20).prop_map(|v| v.to_string()),
    ];
    // Per pitch line: a comment line before it, and a comment after it.
    let line = (prop::option::weighted(0.1, select(vec!["!", "! a comment", "  ! indented", "\t!"])), prop::bool::weighted(0.3));
    let description = prop_oneof![1 => (0usize..=45).prop_map(|n| n.to_string()), 2 => ascii(0x21, 24)];
    (vec((token, line), 1..=40), description, prop::bool::weighted(0.2), prop::bool::weighted(0.3)).prop_map(|(pitches, description, count_first, crlf)| {
        let n = pitches.len();
        // A description that is the integer one past the count reads as a count-first file, as
        // the parse documents. Include signed and zero-padded spellings in that
        // exception. The deterministic test below checks the ambiguous inputs directly.
        let description = if description.trim().parse::<usize>().ok() == Some(n + 1) || description.starts_with('!') { format!("scale {description}") } else { description };
        let mut lines = vec!["! written.scl".to_string(), "!".to_string()];
        if !count_first {
            lines.push(description.clone());
        }
        lines.push(format!(" {n}"));
        lines.push("!".into());
        for (t, (comment, note)) in &pitches {
            lines.extend(comment.map(String::from));
            lines.push(format!(" {t}{}", if *note { "  ! note" } else { "" }));
        }
        let eol = if crlf { "\r\n" } else { "\n" };
        let text = lines.join(eol) + eol;
        Written { text, description: if count_first { String::new() } else { description }, tokens: pitches.into_iter().map(|(t, _)| t).collect() }
    })
}

#[test]
fn a_count_first_header_accepts_a_plus_and_leading_zeroes() {
    for header in ["6", "+6", "006", "+006"] {
        let text = format!("! written.scl\n!\n{header}\n 5\n!\n{}", " -1.0\n".repeat(5));
        let parsed = Scale::parse(&text).unwrap();
        assert!(parsed.description.is_empty());
        assert_eq!(parsed.cents[0], cents_of("5"));
        assert_eq!(&parsed.cents[1..], &[-1.; 5]);
    }
    let standard = Scale::parse("+5\n5\n1.0\n2.0\n3.0\n4.0\n5.0\n").unwrap();
    assert_eq!(standard.description, "+5");
    assert_eq!(standard.cents, [1., 2., 3., 4., 5.]);
}

/// A pitch token's cents, read the way the Scala format defines it: with a period, cents; else a
/// ratio, a bare integer being over 1.
fn cents_of(token: &str) -> f64 {
    if token.contains('.') {
        return token.parse().unwrap();
    }
    let (n, d) = token.split_once('/').unwrap_or((token, "1"));
    1200.0 * (n.parse::<f64>().unwrap() / d.parse::<f64>().unwrap()).log2()
}

/// A scale written as a tuning file, in the standard form or count first, with
/// comments (some indented), CRLF and trailing text, parses back to its description and its
/// degrees. 10,000 cases. Seen failing with the parse's comment filter reading only from the line
/// start (its `trim_start` dropped): an indented comment was read as a pitch line and refused.
#[test]
fn a_written_scale_parses_back_to_its_degrees() {
    props::check(Prop::new(file!(), "scala round trip", 0x5CA1_A002, 10_000), written_scale(), |w: &Written| {
        let s = Scale::parse(&w.text).map_err(|e| format!("refused: {e}"))?;
        if s.description != w.description {
            return Err(format!("description {:?}, wrote {:?}", s.description, w.description));
        }
        let want: Vec<f64> = w.tokens.iter().map(|t| cents_of(t)).collect();
        if s.cents != want {
            return Err(format!("degrees {:?}, wrote {want:?}", s.cents));
        }
        Ok(())
    });
}

/// The pitch class a root note name reads as, by exact arithmetic: the letter's class moved by
/// the count of sharps less flats, or a number under 12.
fn root_class(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Ok(n) = s.parse::<u8>() {
        return (n < 12).then_some(n);
    }
    let mut chars = s.chars();
    let base: i64 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift: i64 = chars.map(|c| match c {
        '#' | '♯' => 1,
        'b' | '♭' => -1,
        _ => 0,
    })
    .sum();
    Some((base + shift).rem_euclid(12) as u8)
}

fn root_text() -> impl Strategy<Value = String> {
    let signs: Vec<&'static [char]> = vec![&['#', '♯'], &['b', '♭'], &['#', 'b', '♯', '♭', 'x', ' ']];
    let named = (
        select(vec!["", " ", "\t"]),
        select(vec!['A', 'B', 'C', 'D', 'E', 'F', 'G', 'a', 'b', 'c', 'g', 'H', 'x']),
        select(signs).prop_flat_map(|set| vec(select(set), 0..=300)),
    )
        .prop_map(|(lead, letter, accidentals)| format!("{lead}{letter}{}", accidentals.into_iter().collect::<String>()));
    prop_oneof![
        1 => (0u32..300).prop_map(|n| n.to_string()),
        1 => vec(0u32..0x3000, 0..=6).prop_map(|cs| cs.into_iter().map(|c| char::from_u32(c).unwrap_or('?')).collect()),
        2 => named,
    ]
}

/// A root note name of any length reads as the class its accidentals move the
/// letter to, and text that is no name is refused, never a panic. 10,000 cases. Seen failing
/// with the sum counted in `i8` again: shrunk to `A` and 119 sharps, which overflowed the
/// eight-bit sum and panicked.
#[test]
fn any_root_note_text_reads_or_is_refused_without_panic() {
    props::check(Prop::new(file!(), "root note", 0x5CA1_A003, 10_000), root_text(), |s: &String| {
        let got = parse_root_note(s);
        if got != root_class(s) {
            return Err(format!("read {got:?}, exact arithmetic gives {:?}", root_class(s)));
        }
        Ok(())
    });
}
