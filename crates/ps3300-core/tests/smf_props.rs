//! Property tests for the Standard MIDI File reader and writer (`ps3300_core::smf`): any bytes
//! read or are refused in time, and a file the writer makes reads back to its events.

mod props;

use std::collections::HashMap;
use std::time::Duration;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use ps3300_core::smf::{self, Smf, TrackOut, WRITE_PPQ};
use props::{Prop, ascii, unit, wide};

/// A file here reads in well under a millisecond; one still reading after this hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// One note as the generator writes it.
#[derive(Debug, Clone, Copy)]
struct Note {
    channel: u8,
    key: u8,
    velocity: u8,
    start_ms: u64,
    end_ms: u64,
}

/// What the writer is given, and the notes and control changes behind each track's events.
#[derive(Debug, Clone)]
struct Written {
    name: String,
    tempo_us: u32,
    tracks: Vec<TrackOut>,
    notes: Vec<Vec<Note>>,
    /// Per track: (ms, channel, cc, value) in the order they were added.
    controls: Vec<Vec<(u64, u8, u8, u8)>>,
}

/// One note as drawn, before the channel and key's last release moves its start.
#[derive(Debug, Clone, Copy)]
struct NoteDraw {
    channel: u8,
    key: u8,
    /// Where the note would start if its key were free, ms.
    at_ms: u64,
    /// Added to the start: 0 about three times in ten, else under 100 ms.
    late_ms: u64,
    /// Length past the 1 ms every note has.
    extra_ms: u64,
    velocity: u8,
    /// The release: a note-off with this velocity, or `None` for a note-on at velocity 0.
    off_velocity: Option<u8>,
}

fn note_draw() -> impl Strategy<Value = NoteDraw> + Clone {
    (
        (0u8..16, 0u8..128, 0u64..600_000),
        prop_oneof![3 => Just(0u64), 7 => 0u64..100],
        wide(13),
        1u8..=127,
        prop::option::weighted(0.5, 0u8..128),
    )
        .prop_map(|((channel, key, at_ms), late_ms, extra_ms, velocity, off_velocity)| NoteDraw { channel, key, at_ms, late_ms, extra_ms, velocity, off_velocity })
}

/// One track: its name, its notes as drawn, and its control changes (ms, channel, cc, value).
type TrackDraw = (String, Vec<NoteDraw>, Vec<(u64, u8, u8, u8)>);

/// Up to four tracks of notes and control changes, at a tempo from 20 to 300 BPM. Notes on one
/// channel and key never overlap (a release may share the millisecond of the next start); every
/// note lasts at least 1 ms. Releases are note-offs or note-ons at velocity 0.
fn written() -> impl Strategy<Value = Written> + Clone {
    let span = smf::MAX_WRITE_BPM - smf::MIN_WRITE_BPM;
    let bpm = prop_oneof![1 => Just(smf::MIN_WRITE_BPM), 1 => Just(smf::MAX_WRITE_BPM), 4 => unit().prop_map(move |u| smf::MIN_WRITE_BPM + u * span)];
    let track = (ascii(0x20, 140), vec(note_draw(), 0..=40), vec((0u64..600_000, 0u8..16, 0u8..128, 0u8..128), 0..=30));
    (ascii(0x20, 140), bpm, vec(track, 0..=4)).prop_map(|(name, bpm, drawn): (String, f64, Vec<TrackDraw>)| {
        let tempo_us = smf::tempo_us(bpm);
        let (mut tracks, mut notes, mut controls) = (Vec::new(), Vec::new(), Vec::new());
        for (track_name, ds, cs) in drawn {
            let mut busy: HashMap<(u8, u8), u64> = HashMap::new();
            let mut track = TrackOut { name: track_name, events: Vec::new() };
            let mut ns = Vec::new();
            for d in ds {
                let free = busy.get(&(d.channel, d.key)).copied().unwrap_or(0);
                let start_ms = free.max(d.at_ms) + d.late_ms;
                let end_ms = start_ms + 1 + d.extra_ms;
                busy.insert((d.channel, d.key), end_ms);
                track.events.push((start_ms, [0x90 | d.channel, d.key, d.velocity]));
                let off = match d.off_velocity {
                    Some(v) => [0x80 | d.channel, d.key, v],
                    None => [0x90 | d.channel, d.key, 0],
                };
                track.events.push((end_ms, off));
                ns.push(Note { channel: d.channel, key: d.key, velocity: d.velocity, start_ms, end_ms });
            }
            for &(ms, ch, cc, v) in &cs {
                track.events.push((ms, [0xB0 | ch, cc, v]));
            }
            tracks.push(track);
            notes.push(ns);
            controls.push(cs);
        }
        Written { name, tempo_us, tracks, notes, controls }
    })
}

/// Seconds at `tick` on the writer's grid at one tempo, as the reader converts it.
fn seconds(tick: u64, tempo_us: u32) -> f64 {
    tick as f64 * f64::from(tempo_us) / 1e6 / f64::from(WRITE_PPQ)
}

/// A name as the file keeps it: its first 127 bytes, trimmed.
fn kept(name: &str) -> String {
    name.chars().take(127).collect::<String>().trim().to_string()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

/// The file's track `i + 1` against what was written for track `i`.
fn same_track(smf: &Smf, w: &Written, i: usize) -> Result<(), String> {
    let t = &smf.tracks[i + 1];
    if t.name != kept(&w.tracks[i].name) {
        return Err(format!("track {i} name {:?}, wrote {:?}", t.name, w.tracks[i].name));
    }
    let tick = |ms: u64| smf::ms_to_tick(ms, w.tempo_us);
    // The writer sorts by tick, then by ms; control changes at one time keep their order.
    let mut want_cc: Vec<(u64, u64, u8, u8, u8)> = w.controls[i].iter().map(|&(ms, ch, cc, v)| (tick(ms), ms, ch, cc, v)).collect();
    want_cc.sort_by_key(|c| (c.0, c.1));
    let got_cc: Vec<(u8, u8, u8)> = t.controls.iter().map(|c| (c.channel, c.cc, c.value)).collect();
    if got_cc != want_cc.iter().map(|c| (c.2, c.3, c.4)).collect::<Vec<_>>() {
        return Err(format!("track {i} control changes {got_cc:?}, wrote {want_cc:?}"));
    }
    for (c, &(t0, ms, ..)) in t.controls.iter().zip(&want_cc) {
        if !close(c.time_s, seconds(t0, w.tempo_us)) {
            return Err(format!("track {i}: a control change written at {ms} ms reads at {} s", c.time_s));
        }
    }
    let mut want: Vec<(u64, u8, u8, u8, u64)> =
        w.notes[i].iter().map(|n| (tick(n.start_ms), n.key, n.channel, n.velocity, tick(n.end_ms))).collect();
    want.sort_unstable();
    let mut got = Vec::new();
    for n in &t.notes {
        let at = |s: f64| (s * 1e6 * f64::from(WRITE_PPQ) / f64::from(w.tempo_us)).round() as u64;
        got.push((at(n.start_s), n.key, n.channel, n.velocity, at(n.end_s)));
    }
    got.sort_unstable();
    if got != want {
        return Err(format!("track {i} notes (start tick, key, channel, velocity, end tick) {got:?}, wrote {want:?}"));
    }
    // ms_to_tick's promise: an event reads back no later than it was written, and at most one
    // grid step early.
    let step = f64::from(w.tempo_us) / 1e6 / f64::from(WRITE_PPQ);
    for n in &w.notes[i] {
        for ms in [n.start_ms, n.end_ms] {
            let late = ms as f64 / 1000.0 - seconds(tick(ms), w.tempo_us);
            if !(-1e-9..step).contains(&late) {
                return Err(format!("{ms} ms reads {late} s early, the grid step is {step} s"));
            }
        }
    }
    Ok(())
}

/// A format 1 file from `write_format_1`, of up to four tracks of notes and control
/// changes at 20 to 300 BPM, reads back to the tempo, the names, every control change in order
/// and every note at its tick, each event at most one grid step early. 10,000 cases. Seen failing
/// with the writer's variable-length deltas missing their continuation bit (`put_vlq` without
/// `| 0x80`): shrunk to one control change at tick 400, whose delta takes two bytes, refused as a
/// data byte with no running status.
#[test]
fn a_written_file_reads_back_to_its_events() {
    props::check(Prop::new(file!(), "smf round trip", 0x5AF0_0001, 10_000), written(), |w: &Written| {
        let bytes = smf::write_format_1(&w.name, w.tempo_us, &w.tracks);
        let smf = smf::parse(&bytes).map_err(|e| format!("refused: {e}"))?;
        if (smf.format, smf.ticks_per_quarter, smf.tracks.len()) != (1, Some(WRITE_PPQ), w.tracks.len() + 1) {
            return Err(format!("format {}, ppq {:?}, {} tracks", smf.format, smf.ticks_per_quarter, smf.tracks.len()));
        }
        if smf.tempo_map != [(0.0, w.tempo_us)] {
            return Err(format!("tempo map {:?}, wrote {} us", smf.tempo_map, w.tempo_us));
        }
        if smf.tracks[0].name != kept(&w.name) || !smf.tracks[0].notes.is_empty() {
            return Err(format!("conductor track {:?}", smf.tracks[0]));
        }
        (0..w.tracks.len()).try_for_each(|i| same_track(&smf, w, i))
    });
}

/// Bytes that are mostly a MIDI file: a written file with bytes flipped, cut, repeated or
/// inserted; a header with chunks of random events and lengths that may lie; or noise.
fn smf_bytes() -> impl Strategy<Value = Vec<u8>> {
    let noise = (prop::bool::weighted(0.5), vec(any::<u8>(), 0..=200)).prop_map(|(header, n)| {
        let mut b = if header { b"MThd".to_vec() } else { Vec::new() };
        b.extend(n);
        b
    });
    // One event of a chunk: a delta byte under 4, then a meta, a SysEx, a lone byte or a channel
    // message, then up to three stray bytes.
    let event = (
        0u8..4,
        prop_oneof![
            1 => (select(vec![0x51u8, 0x03, 0x2F, 0x58]), 0u8..8).prop_map(|(m, l)| vec![0xFF, m, l]),
            1 => (select(vec![0xF0u8, 0xF7]), 0u8..8).prop_map(|(s, l)| vec![s, l]),
            1 => any::<u8>().prop_map(|b| vec![b]),
            3 => (0x80u8..=0xFF, 0u8..128, 0u8..128).prop_map(|(s, a, b)| vec![s, a, b]),
        ],
        vec(any::<u8>(), 0..=3),
    );
    let chunk = (vec(event, 0..=30), prop::option::weighted(0.2, 0u32..1 << 31)).prop_map(|(events, lie)| {
        let body: Vec<u8> = events.into_iter().flat_map(|(delta, e, extra)| std::iter::once(delta).chain(e).chain(extra)).collect();
        let mut c = b"MTrk".to_vec();
        c.extend(lie.unwrap_or(body.len() as u32).to_be_bytes());
        c.extend(body);
        c
    });
    let division = prop_oneof![1 => Just(0u16), 1 => (0u16..0x8000).prop_map(|d| 0x8000 | d), 2 => 1u16..=960];
    let header = (prop_oneof![9 => Just(6u32), 1 => 0u32..20], 0u16..4, 0u16..5, division, vec(chunk, 0..=3)).prop_map(|(len, format, ntrks, division, chunks)| {
        let mut b = b"MThd".to_vec();
        b.extend(len.to_be_bytes());
        b.extend(format.to_be_bytes());
        b.extend(ntrks.to_be_bytes());
        b.extend(division.to_be_bytes());
        b.extend(chunks.into_iter().flatten());
        b
    });
    // A written file with one to eight edits, each at a place drawn as a share of the length it
    // finds: set a byte, set one of the bytes the reader branches on, cut the rest, insert junk,
    // repeat a run or drop one.
    let edit = (
        any::<Index>(),
        prop_oneof![
            any::<u8>().prop_map(Edit::Set),
            select(vec![0x00u8, 0x7F, 0x80, 0xFF, 0xF0, 0xF7, 0x2F, 0x51]).prop_map(Edit::Set),
            Just(Edit::Cut),
            vec(any::<u8>(), 1..=8).prop_map(Edit::Insert),
            (1usize..=16).prop_map(Edit::Repeat),
            (1usize..=16).prop_map(Edit::Drop),
        ],
    );
    let edited = (written(), vec(edit, 1..=8)).prop_map(|(w, edits)| {
        let mut b = smf::write_format_1(&w.name, w.tempo_us, &w.tracks);
        for (at, e) in edits {
            if b.is_empty() {
                break;
            }
            let at = at.index(b.len());
            match e {
                Edit::Set(v) => b[at] = v,
                Edit::Cut => b.truncate(at),
                Edit::Insert(junk) => {
                    b.splice(at..at, junk);
                }
                Edit::Repeat(n) => {
                    let copy = b[at..(at + n).min(b.len())].to_vec();
                    b.splice(at..at, copy);
                }
                Edit::Drop(n) => {
                    let end = (at + n).min(b.len());
                    b.drain(at..end);
                }
            }
        }
        b
    });
    prop_oneof![1 => noise, 1 => header, 2 => edited]
}

/// One edit to a written file's bytes.
#[derive(Debug, Clone)]
enum Edit {
    Set(u8),
    Cut,
    Insert(Vec<u8>),
    Repeat(usize),
    Drop(usize),
}

/// What every file the reader accepts must hold.
fn sane(smf: &Smf) -> Result<(), String> {
    let time = |s: f64| s.is_finite() && s >= 0.0;
    if !smf.tempo_map.windows(2).all(|w| w[0].0 <= w[1].0) || !smf.tempo_map.iter().all(|t| time(t.0)) {
        return Err(format!("tempo map {:?}", smf.tempo_map));
    }
    for (i, t) in smf.tracks.iter().enumerate() {
        if t.index != i {
            return Err(format!("track {i} says it is {}", t.index));
        }
        for n in &t.notes {
            if !time(n.start_s) || !time(n.end_s) || n.end_s < n.start_s || n.key > 127 || n.channel > 15 || !(1..=127).contains(&n.velocity) {
                return Err(format!("track {i} note {n:?}"));
            }
        }
        if !t.notes.windows(2).all(|w| (w[0].start_s, w[0].key) <= (w[1].start_s, w[1].key)) {
            return Err(format!("track {i} notes out of order"));
        }
        for c in &t.controls {
            if !time(c.time_s) || c.channel > 15 || c.cc > 127 || c.value > 127 {
                return Err(format!("track {i} control {c:?}"));
            }
        }
        if !t.controls.windows(2).all(|w| w[0].time_s <= w[1].time_s) {
            return Err(format!("track {i} control changes out of time order"));
        }
    }
    if !time(smf.duration_s()) || !smf.initial_bpm().is_finite() {
        return Err(format!("duration {} s, {} BPM", smf.duration_s(), smf.initial_bpm()));
    }
    Ok(())
}

/// Any bytes read as a file or are refused, in time and without a panic, and every
/// file read has finite times that never run backwards, notes that end no earlier than they
/// start, and data bytes under 128. 20,000 cases. Seen failing with the reader's bounds check
/// taken out of `Reader::take` (`&self.b[self.i..end]` for `self.b.get(self.i..end)?`): shrunk
/// to a 33-byte file whose one meta event claims 7,554 bytes of an 11-byte track, which panicked
/// on the slice ("range end index 7559 out of range for slice of length 11").
#[test]
fn any_bytes_read_as_a_file_or_are_refused_in_time() {
    props::check_in_time(Prop::new(file!(), "smf parse", 0x5AF0_0002, 20_000), LIMIT, smf_bytes, |b: &Vec<u8>| {
        match smf::parse(b) {
            Ok(smf) => sane(&smf),
            Err(_) => Ok(()),
        }
    });
}
