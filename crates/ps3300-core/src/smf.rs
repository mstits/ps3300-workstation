//! Standard MIDI File reader: formats 0 and 1, running status, the whole
//! tempo map, note-on/note-off pairing into notes timed in seconds, and the
//! control changes of every track. And a format 1 writer (`write_format_1`)
//! for the files export_gesture makes.
//!
//! Format 0 files carry every part on one track; they are split into one
//! track per MIDI channel so parts can still be routed to panels.

use std::collections::{HashMap, VecDeque};

/// Tempo before the first Set Tempo event: 120 BPM.
pub const DEFAULT_TEMPO_US: u32 = 500_000;

/// One control change, timed in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmfControl {
    pub time_s: f64,
    /// Zero-based MIDI channel.
    pub channel: u8,
    pub cc: u8,
    pub value: u8,
}

/// One note, paired from its note-on and note-off.
#[derive(Debug, Clone, PartialEq)]
pub struct SmfNote {
    pub start_s: f64,
    pub end_s: f64,
    /// MIDI key as written in the file (not folded).
    pub key: u8,
    pub velocity: u8,
    /// Zero-based MIDI channel.
    pub channel: u8,
}

impl SmfNote {
    pub fn duration_s(&self) -> f64 {
        (self.end_s - self.start_s).max(0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SmfTrack {
    /// Position in `Smf::tracks`, the number tools refer to.
    pub index: usize,
    /// First Track Name meta event, empty if none.
    pub name: String,
    /// First program change on the track's channel (or anywhere on the track).
    pub program: Option<u8>,
    /// Zero-based channel of the first note, else of the first channel message.
    pub channel: Option<u8>,
    /// Sorted by start time, then key.
    pub notes: Vec<SmfNote>,
    /// Control changes in file order, which is time order.
    pub controls: Vec<SmfControl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Smf {
    pub format: u16,
    /// Ticks per quarter note; `None` for SMPTE timing.
    pub ticks_per_quarter: Option<u16>,
    /// Every tempo change as (seconds, microseconds per quarter note), in order.
    pub tempo_map: Vec<(f64, u32)>,
    pub tracks: Vec<SmfTrack>,
}

impl Smf {
    /// End of the last note, seconds.
    pub fn duration_s(&self) -> f64 {
        self.tracks.iter().flat_map(|t| &t.notes).map(|n| n.end_s).fold(0.0, f64::max)
    }

    /// Tempo at the start in beats per minute.
    pub fn initial_bpm(&self) -> f64 {
        let us = self.tempo_map.first().filter(|(s, _)| *s <= 0.0).map_or(DEFAULT_TEMPO_US, |t| t.1);
        60_000_000.0 / f64::from(us.max(1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SmfError {
    #[error("not a Standard MIDI File (no MThd header)")]
    NotSmf,
    #[error("MIDI file format {0} is not supported; only formats 0 and 1 are")]
    UnsupportedFormat(u16),
    #[error("ticks per quarter note is 0")]
    ZeroDivision,
    #[error("track {track}: file ends inside an event")]
    Truncated { track: usize },
    #[error("track {track}: {what} at byte {offset}")]
    Malformed { track: usize, offset: usize, what: &'static str },
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let v = *self.b.get(self.i)?;
        self.i += 1;
        Some(v)
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.i.checked_add(n)?;
        let s = self.b.get(self.i..end)?;
        self.i = end;
        Some(s)
    }

    /// Variable-length quantity, at most four bytes.
    fn vlq(&mut self) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let c = self.byte()?;
            v = (v << 7) | u32::from(c & 0x7F);
            if c & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

#[derive(Debug, Clone, Copy)]
struct TickNote {
    start: u64,
    end: u64,
    key: u8,
    velocity: u8,
    channel: u8,
}

#[derive(Debug, Default)]
struct RawTrack {
    name: String,
    first_program: Option<u8>,
    programs: [Option<u8>; 16],
    first_channel: Option<u8>,
    first_note_channel: Option<u8>,
    notes: Vec<TickNote>,
    tempos: Vec<(u64, u32)>,
    /// (tick, channel, cc, value)
    controls: Vec<(u64, u8, u8, u8)>,
}

fn parse_track(track: usize, bytes: &[u8]) -> Result<RawTrack, SmfError> {
    let mut r = Reader { b: bytes, i: 0 };
    let mut out = RawTrack::default();
    let mut open: HashMap<(u8, u8), VecDeque<(u64, u8)>> = HashMap::new();
    let mut tick = 0u64;
    let mut status: Option<u8> = None;
    let truncated = SmfError::Truncated { track };
    while r.i < bytes.len() {
        tick += u64::from(r.vlq().ok_or(truncated.clone())?);
        let at = r.i;
        let lead = r.byte().ok_or(truncated.clone())?;
        if lead == 0xFF {
            let kind = r.byte().ok_or(truncated.clone())?;
            let len = r.vlq().ok_or(truncated.clone())? as usize;
            let data = r.take(len).ok_or(truncated.clone())?;
            match kind {
                0x51 if len == 3 => out.tempos.push((tick, u32::from_be_bytes([0, data[0], data[1], data[2]]))),
                0x03 if out.name.is_empty() => out.name = data.iter().map(|&c| char::from(c)).collect::<String>().trim().to_string(),
                0x2F => break,
                _ => {}
            }
            // A meta event cancels running status: any system message does, so a data byte after
            // one is malformed, not a note on the last channel message's status.
            status = None;
            continue;
        }
        if lead == 0xF0 || lead == 0xF7 {
            let len = r.vlq().ok_or(truncated.clone())? as usize;
            r.take(len).ok_or(truncated.clone())?;
            // A SysEx cancels running status too.
            status = None;
            continue;
        }
        let (st, first_data) = if lead & 0x80 != 0 {
            if lead >= 0xF0 {
                return Err(SmfError::Malformed { track, offset: at, what: "system message inside a track" });
            }
            status = Some(lead);
            (lead, None)
        } else {
            let st = status.ok_or(SmfError::Malformed { track, offset: at, what: "data byte with no running status" })?;
            (st, Some(lead))
        };
        let kind = st & 0xF0;
        let channel = st & 0x0F;
        let d1 = match first_data {
            Some(d) => d,
            None => r.byte().ok_or(truncated.clone())?,
        };
        let d2 = if matches!(kind, 0xC0 | 0xD0) { 0 } else { r.byte().ok_or(truncated.clone())? };
        if d1 & 0x80 != 0 || d2 & 0x80 != 0 {
            return Err(SmfError::Malformed { track, offset: at, what: "status byte where a data byte belongs" });
        }
        out.first_channel.get_or_insert(channel);
        match kind {
            0x90 if d2 > 0 => {
                out.first_note_channel.get_or_insert(channel);
                open.entry((channel, d1)).or_default().push_back((tick, d2));
            }
            0x80 | 0x90 => {
                if let Some((start, velocity)) = open.get_mut(&(channel, d1)).and_then(VecDeque::pop_front) {
                    out.notes.push(TickNote { start, end: tick, key: d1, velocity, channel });
                }
            }
            0xC0 => {
                out.first_program.get_or_insert(d1);
                out.programs[usize::from(channel)].get_or_insert(d1);
            }
            0xB0 => out.controls.push((tick, channel, d1, d2)),
            _ => {}
        }
    }
    // Notes never released end with the track.
    for ((channel, key), q) in open {
        for (start, velocity) in q {
            out.notes.push(TickNote { start, end: tick, key, velocity, channel });
        }
    }
    Ok(out)
}

/// Converts ticks to seconds through every tempo change.
struct TempoMap {
    /// (tick, seconds at that tick, microseconds per quarter)
    segments: Vec<(u64, f64, u32)>,
    ppq: f64,
}

impl TempoMap {
    fn new(ppq: u16, mut changes: Vec<(u64, u32)>) -> Self {
        changes.sort_by_key(|c| c.0);
        let ppq = f64::from(ppq);
        let mut segments: Vec<(u64, f64, u32)> = vec![(0, 0.0, DEFAULT_TEMPO_US)];
        for (tick, us) in changes {
            let (t0, s0, us0) = segments[segments.len() - 1];
            if tick == t0 {
                segments.pop();
                segments.push((t0, s0, us));
            } else {
                segments.push((tick, s0 + (tick - t0) as f64 * f64::from(us0) / 1e6 / ppq, us));
            }
        }
        Self { segments, ppq }
    }

    fn seconds(&self, tick: u64) -> f64 {
        let i = self.segments.partition_point(|s| s.0 <= tick).saturating_sub(1);
        let (t0, s0, us) = self.segments[i];
        s0 + (tick - t0) as f64 * f64::from(us) / 1e6 / self.ppq
    }
}

/// Parse a Standard MIDI File.
pub fn parse(bytes: &[u8]) -> Result<Smf, SmfError> {
    if bytes.len() < 14 || &bytes[0..4] != b"MThd" {
        return Err(SmfError::NotSmf);
    }
    let header_len = be32(bytes, 4) as usize;
    if header_len < 6 {
        return Err(SmfError::NotSmf);
    }
    let format = be16(bytes, 8);
    if format > 1 {
        return Err(SmfError::UnsupportedFormat(format));
    }
    let division = be16(bytes, 12);
    let mut raw = Vec::new();
    let mut i = 8usize.saturating_add(header_len);
    while i.saturating_add(8) <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = be32(bytes, i + 4) as usize;
        let body_start = i + 8;
        let body_end = body_start.saturating_add(len).min(bytes.len());
        if id == b"MTrk" {
            raw.push(parse_track(raw.len(), &bytes[body_start..body_end])?);
        }
        i = body_end;
    }

    let ticks_per_quarter = (division & 0x8000 == 0).then_some(division);
    let to_seconds: Box<dyn Fn(u64) -> f64> = match ticks_per_quarter {
        Some(0) => return Err(SmfError::ZeroDivision),
        Some(ppq) => {
            let map = TempoMap::new(ppq, raw.iter().flat_map(|t| t.tempos.iter().copied()).collect());
            Box::new(move |t| map.seconds(t))
        }
        None => {
            // SMPTE: high byte is minus the frame rate, low byte ticks per frame.
            let fps = match (division >> 8) as u8 as i8 {
                -29 => 29.97,
                f => f64::from(f.unsigned_abs()),
            };
            let per_second = fps * f64::from(division & 0xFF);
            if per_second <= 0.0 {
                return Err(SmfError::ZeroDivision);
            }
            Box::new(move |t| t as f64 / per_second)
        }
    };
    let mut tempo_changes: Vec<(u64, u32)> = raw.iter().flat_map(|t| t.tempos.iter().copied()).collect();
    tempo_changes.sort_by_key(|c| c.0);
    let tempo_map = if ticks_per_quarter.is_some() { tempo_changes.iter().map(|&(t, us)| (to_seconds(t), us)).collect() } else { Vec::new() };

    let to_track = |index: usize, name: String, program: Option<u8>, channel: Option<u8>, notes: Vec<TickNote>, controls: &[(u64, u8, u8, u8)]| {
        let mut notes: Vec<SmfNote> = notes
            .into_iter()
            .map(|n| SmfNote { start_s: to_seconds(n.start), end_s: to_seconds(n.end), key: n.key, velocity: n.velocity, channel: n.channel })
            .collect();
        notes.sort_by(|a, b| a.start_s.total_cmp(&b.start_s).then(a.key.cmp(&b.key)));
        let controls = controls.iter().map(|&(t, channel, cc, value)| SmfControl { time_s: to_seconds(t), channel, cc, value }).collect();
        SmfTrack { index, name, program, channel, notes, controls }
    };

    let mut tracks = Vec::new();
    for t in raw {
        let mut channels: Vec<u8> = Vec::new();
        for n in &t.notes {
            if !channels.contains(&n.channel) {
                channels.push(n.channel);
            }
        }
        if format == 0 && channels.len() > 1 {
            channels.sort_unstable();
            // Control changes go with their channel's track; those on a channel with no notes are dropped.
            for ch in channels {
                let notes: Vec<TickNote> = t.notes.iter().copied().filter(|n| n.channel == ch).collect();
                let controls: Vec<(u64, u8, u8, u8)> = t.controls.iter().copied().filter(|c| c.1 == ch).collect();
                let name = if t.name.is_empty() { format!("channel {}", ch + 1) } else { format!("{} ch {}", t.name, ch + 1) };
                tracks.push(to_track(tracks.len(), name, t.programs[usize::from(ch)], Some(ch), notes, &controls));
            }
        } else {
            let channel = t.first_note_channel.or(t.first_channel);
            let program = channel.and_then(|c| t.programs[usize::from(c)]).or(t.first_program);
            tracks.push(to_track(tracks.len(), t.name, program, channel, t.notes, &t.controls));
        }
    }
    Ok(Smf { format, ticks_per_quarter, tempo_map, tracks })
}

/// Ticks per quarter note in the files `write_format_1` makes.
pub const WRITE_PPQ: u16 = 960;
/// Tempo range `write_format_1` takes, BPM.
pub const MIN_WRITE_BPM: f64 = 20.0;
pub const MAX_WRITE_BPM: f64 = 300.0;

/// Microseconds per quarter note for `bpm`, as a Set Tempo event stores it.
pub fn tempo_us(bpm: f64) -> u32 {
    (60_000_000.0 / bpm.clamp(MIN_WRITE_BPM, MAX_WRITE_BPM)).round() as u32
}

/// The tick at or before `ms` on the `WRITE_PPQ` grid at `tempo_us`. Rounded down, so the file
/// puts an event no later than it happened: read back and rounded to the millisecond it lands at
/// most one grid step early (3.1 ms at 20 BPM), so an event written at a 10 ms tick stays inside
/// that tick.
pub fn ms_to_tick(ms: u64, tempo_us: u32) -> u64 {
    let ticks = u128::from(ms) * 1000 * u128::from(WRITE_PPQ) / u128::from(tempo_us.max(1));
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// One track to write: its name and its channel messages, each at a time in ms.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackOut {
    pub name: String,
    /// Three-byte channel messages (note-on, note-off, control change).
    pub events: Vec<(u64, [u8; 3])>,
}

fn put_vlq(out: &mut Vec<u8>, mut v: u64) {
    let mut bytes = vec![(v & 0x7F) as u8];
    v >>= 7;
    while v > 0 {
        bytes.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    bytes.reverse();
    out.extend(bytes);
}

fn put_chunk(out: &mut Vec<u8>, id: &[u8; 4], body: &[u8]) {
    out.extend(id);
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(body);
}

fn put_name(body: &mut Vec<u8>, name: &str) {
    let text: Vec<u8> = name.bytes().take(127).collect();
    body.extend([0x00, 0xFF, 0x03]);
    put_vlq(body, text.len() as u64);
    body.extend(text);
}

/// Order at one time: releases, then control changes, then new notes, as the sequencer plays them.
fn send_rank(m: &[u8; 3]) -> u8 {
    match m[0] & 0xF0 {
        0x80 => 0,
        0x90 if m[2] == 0 => 0,
        0x90 => 2,
        _ => 1,
    }
}

/// A format 1 file at `WRITE_PPQ`: a conductor track with `name`, `tempo_us` and 4/4, then one
/// MTrk per entry of `tracks`, each starting with its name. Events are placed with `ms_to_tick`
/// and sorted by time, then by `send_rank`; equal events keep their order.
pub fn write_format_1(name: &str, tempo_us: u32, tracks: &[TrackOut]) -> Vec<u8> {
    let mut out = b"MThd".to_vec();
    out.extend(6u32.to_be_bytes());
    out.extend(1u16.to_be_bytes());
    out.extend(((tracks.len() + 1).min(usize::from(u16::MAX)) as u16).to_be_bytes());
    out.extend(WRITE_PPQ.to_be_bytes());

    let mut conductor = Vec::new();
    put_name(&mut conductor, name);
    conductor.extend([0x00, 0xFF, 0x51, 0x03]);
    conductor.extend(&tempo_us.to_be_bytes()[1..]);
    conductor.extend([0x00, 0xFF, 0x58, 0x04, 0x04, 0x02, 0x18, 0x08]);
    conductor.extend([0x00, 0xFF, 0x2F, 0x00]);
    put_chunk(&mut out, b"MTrk", &conductor);

    for t in tracks {
        let mut body = Vec::new();
        put_name(&mut body, &t.name);
        let mut events: Vec<(u64, u64, u8, [u8; 3])> =
            t.events.iter().map(|&(ms, m)| (ms_to_tick(ms, tempo_us), ms, send_rank(&m), m)).collect();
        events.sort_by_key(|e| (e.0, e.1, e.2));
        let mut last = 0u64;
        for (tick, _, _, m) in events {
            put_vlq(&mut body, tick - last);
            body.extend(m);
            last = tick;
        }
        body.extend([0x00, 0xFF, 0x2F, 0x00]);
        put_chunk(&mut out, b"MTrk", &body);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vlq(mut v: u32) -> Vec<u8> {
        let mut out = vec![(v & 0x7F) as u8];
        v >>= 7;
        while v > 0 {
            out.insert(0, (v & 0x7F) as u8 | 0x80);
            v >>= 7;
        }
        out
    }

    /// One track body from (delta ticks, bytes) events, with End of Track appended.
    fn track(events: &[(u32, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (dt, ev) in events {
            body.extend(vlq(*dt));
            body.extend_from_slice(ev);
        }
        body.extend([0x00, 0xFF, 0x2F, 0x00]);
        body
    }

    fn file(format: u16, division: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
        let mut f = b"MThd".to_vec();
        f.extend(6u32.to_be_bytes());
        f.extend(format.to_be_bytes());
        f.extend((tracks.len() as u16).to_be_bytes());
        f.extend(division.to_be_bytes());
        for t in tracks {
            f.extend(b"MTrk");
            f.extend((t.len() as u32).to_be_bytes());
            f.extend(t);
        }
        f
    }

    fn tempo(bpm: u32) -> [u8; 6] {
        let us = 60_000_000 / bpm;
        [0xFF, 0x51, 0x03, (us >> 16) as u8, (us >> 8) as u8, us as u8]
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn format_1_with_a_mid_file_tempo_change() {
        // Conductor track: 120 BPM, then 60 BPM from beat 2 (tick 960 at 480 ppq).
        let conductor = track(&[(0, &tempo(120)), (960, &tempo(60))]);
        let lead = track(&[
            (0, b"\xFF\x03\x04Lead"),
            (0, &[0xC1, 81]),
            (0, &[0x91, 60, 100]),
            (480, &[60, 0]),          // running status, velocity-0 note-off
            (0, &[0xF0, 0x02, 0x7E, 0xF7]),
            (480, &[0x91, 64, 90]),
            (0, b"\xFF\x01\x03abc"),
            (480, &[0x81, 64, 0x40]), // explicit note-off
        ]);
        let smf = parse(&file(1, 480, &[conductor, lead])).unwrap();
        assert_eq!(smf.format, 1);
        assert_eq!(smf.ticks_per_quarter, Some(480));
        assert_eq!(smf.tempo_map.len(), 2);
        assert!(close(smf.tempo_map[1].0, 1.0), "tempo change lands at 1 s: {:?}", smf.tempo_map);
        assert!(close(smf.initial_bpm(), 120.0));
        assert!(smf.tracks[0].notes.is_empty());
        let t = &smf.tracks[1];
        assert_eq!((t.index, t.name.as_str(), t.program, t.channel), (1, "Lead", Some(81), Some(1)));
        assert_eq!(t.notes.len(), 2);
        assert!(close(t.notes[0].start_s, 0.0) && close(t.notes[0].end_s, 0.5));
        assert_eq!((t.notes[0].key, t.notes[0].velocity), (60, 100));
        // Tick 960 to 1440 runs at 60 BPM: one second.
        assert!(close(t.notes[1].start_s, 1.0) && close(t.notes[1].end_s, 2.0), "{:?}", t.notes[1]);
        assert!(close(smf.duration_s(), 2.0));
    }

    #[test]
    fn a_data_byte_after_a_meta_or_sysex_is_refused() {
        // Any system message cancels running status: a bare data byte after one is malformed, not
        // a note on the last channel message's status. Seen parsed under the stale status.
        let t = track(&[(0, &[0x90, 60, 100]), (0, b"\xFF\x01\x03abc"), (0, &[61])]);
        assert!(matches!(parse(&file(0, 480, &[t])), Err(SmfError::Malformed { what: "data byte with no running status", .. })));
        let t = track(&[(0, &[0x90, 60, 100]), (0, &[0xF0, 0x02, 0x7E, 0xF7]), (0, &[61])]);
        assert!(matches!(parse(&file(0, 480, &[t])), Err(SmfError::Malformed { what: "data byte with no running status", .. })));
    }

    #[test]
    fn a_tempo_change_inside_a_note_bends_its_length() {
        // Format 0: the note spans ticks 0 to 960; the tempo halves at tick 480.
        let t = track(&[(0, &tempo(120)), (0, &[0x90, 72, 80]), (480, &tempo(60)), (480, &[0x80, 72, 0])]);
        let smf = parse(&file(0, 480, &[t])).unwrap();
        let n = &smf.tracks[0].notes[0];
        assert!(close(n.end_s, 0.5 + 1.0), "{n:?}");
    }

    #[test]
    fn overlapping_same_key_notes_pair_first_in_first_out() {
        let t = track(&[(0, &[0x90, 60, 100]), (100, &[0x90, 60, 90]), (100, &[0x80, 60, 0]), (100, &[0x80, 60, 0])]);
        let smf = parse(&file(1, 100, &[t])).unwrap();
        let n = &smf.tracks[0].notes;
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].velocity, n[1].velocity), (100, 90));
        assert!(close(n[0].end_s, 1.0) && close(n[1].end_s, 1.5));
    }

    #[test]
    fn unreleased_notes_end_with_the_track_and_stray_offs_are_ignored() {
        let t = track(&[(0, &[0x80, 50, 0]), (0, &[0x90, 50, 70]), (200, &[0xB0, 7, 100])]);
        let smf = parse(&file(1, 100, &[t])).unwrap();
        let n = &smf.tracks[0].notes;
        assert_eq!(n.len(), 1);
        assert!(close(n[0].end_s, 1.0));
    }

    #[test]
    fn format_0_splits_into_one_track_per_channel() {
        let t = track(&[
            (0, b"\xFF\x03\x04Song"),
            (0, &[0xC0, 33]),
            (0, &[0xC9, 0]),
            (0, &[0x99, 36, 100]),
            (0, &[0x90, 40, 100]),
            (100, &[0x89, 36, 0]),
            (0, &[0x80, 40, 0]),
        ]);
        let smf = parse(&file(0, 100, &[t])).unwrap();
        assert_eq!(smf.tracks.len(), 2);
        assert_eq!((smf.tracks[0].name.as_str(), smf.tracks[0].channel, smf.tracks[0].program), ("Song ch 1", Some(0), Some(33)));
        assert_eq!((smf.tracks[1].name.as_str(), smf.tracks[1].channel, smf.tracks[1].program), ("Song ch 10", Some(9), Some(0)));
        assert_eq!(smf.tracks[1].index, 1);
    }

    #[test]
    fn smpte_timing_ignores_tempo() {
        // 25 fps, 40 ticks per frame: 1000 ticks per second.
        let division = (u16::from((-25i8) as u8) << 8) | 40;
        let t = track(&[(0, &tempo(60)), (500, &[0x90, 60, 1]), (1000, &[0x80, 60, 0])]);
        let smf = parse(&file(1, division, &[t])).unwrap();
        assert_eq!(smf.ticks_per_quarter, None);
        let n = &smf.tracks[0].notes[0];
        assert!(close(n.start_s, 0.5) && close(n.end_s, 1.5));
    }

    #[test]
    fn bad_files_are_refused() {
        assert_eq!(parse(b"RIFF....WAVEfmt "), Err(SmfError::NotSmf));
        assert_eq!(parse(&file(2, 96, &[])), Err(SmfError::UnsupportedFormat(2)));
        assert_eq!(parse(&file(1, 0, &[track(&[])])), Err(SmfError::ZeroDivision));
        let orphan = track(&[(0, &[60, 100])]);
        assert!(matches!(parse(&file(1, 96, &[orphan])), Err(SmfError::Malformed { what: "data byte with no running status", .. })));
        let mut cut = file(1, 96, &[track(&[(0, &[0x90, 60, 100])])]);
        let body_len = cut.len() - 22;
        cut.truncate(22 + 2);
        cut[18..22].copy_from_slice(&(body_len as u32).to_be_bytes());
        assert_eq!(parse(&cut), Err(SmfError::Truncated { track: 0 }));
    }

    #[test]
    fn unknown_chunks_are_skipped() {
        let mut f = file(1, 96, &[]);
        f.extend(b"XFIH");
        f.extend(3u32.to_be_bytes());
        f.extend([1, 2, 3]);
        let t = track(&[(0, &[0x90, 60, 100]), (96, &[0x90, 60, 0])]);
        f.extend(b"MTrk");
        f.extend((t.len() as u32).to_be_bytes());
        f.extend(&t);
        let smf = parse(&f).unwrap();
        assert_eq!(smf.tracks.len(), 1);
        assert_eq!(smf.tracks[0].notes.len(), 1);
    }

    #[test]
    fn control_changes_are_read_with_their_channel_and_time() {
        let t = track(&[(0, &[0xB2, 39, 10]), (0, &[0x92, 60, 100]), (100, &[0xB2, 39, 20]), (0, &[44, 5]), (100, &[0x82, 60, 0])]);
        let smf = parse(&file(1, 100, &[t])).unwrap();
        let c = &smf.tracks[0].controls;
        assert_eq!(c.len(), 3, "running status carries a control change too");
        assert_eq!((c[0].channel, c[0].cc, c[0].value), (2, 39, 10));
        assert!(close(c[1].time_s, 0.5) && close(c[2].time_s, 0.5));
        assert_eq!((c[2].cc, c[2].value), (44, 5));
        // Format 0: each channel's control changes go with its notes.
        let t = track(&[(0, &[0xB0, 7, 1]), (0, &[0xB1, 7, 2]), (0, &[0x90, 60, 9]), (0, &[0x91, 62, 9]), (10, &[0x80, 60, 0]), (0, &[0x81, 62, 0])]);
        let smf = parse(&file(0, 100, &[t])).unwrap();
        assert_eq!(smf.tracks[1].controls, vec![SmfControl { time_s: 0.0, channel: 1, cc: 7, value: 2 }]);
    }

    #[test]
    fn a_written_file_reads_back_with_its_tempo_notes_and_controls() {
        let us = tempo_us(97.0);
        assert_eq!(us, 618_557);
        let lead = TrackOut {
            name: "LEFT".into(),
            events: vec![(1230, [0x80, 60, 0]), (0, [0xB0, 39, 64]), (0, [0x90, 60, 96]), (1230, [0x90, 60, 80]), (2000, [0x80, 60, 0])],
        };
        let mixer = TrackOut { name: "MIXER".into(), events: vec![(500, [0xB0, 22, 90])] };
        let bytes = write_format_1("Sweep", us, &[lead, mixer]);
        let smf = parse(&bytes).unwrap();
        assert_eq!((smf.format, smf.ticks_per_quarter, smf.tracks.len()), (1, Some(WRITE_PPQ), 3));
        assert_eq!(smf.tracks[0].name, "Sweep");
        assert_eq!(smf.tempo_map, vec![(0.0, us)]);
        assert_eq!((smf.tracks[1].name.as_str(), smf.tracks[2].name.as_str()), ("LEFT", "MIXER"));
        // At 97 BPM the grid step is 0.64 ms, so a time reads back up to one step early.
        let ms = |s: f64| s * 1000.0;
        let near = |got: f64, want: f64| got <= want + 1e-6 && got > want - 0.65;
        let n = &smf.tracks[1].notes;
        assert_eq!(n.len(), 2, "the release at 1230 ms is written before the new note-on there: {n:?}");
        assert!(near(ms(n[0].start_s), 0.0) && near(ms(n[0].end_s), 1230.0) && n[0].velocity == 96, "{n:?}");
        assert!(near(ms(n[1].start_s), 1230.0) && near(ms(n[1].end_s), 2000.0) && n[1].velocity == 80, "{n:?}");
        let c = smf.tracks[2].controls[0];
        assert_eq!((c.channel, c.cc, c.value), (0, 22, 90));
        assert!(near(ms(c.time_s), 500.0), "{c:?}");
    }

    #[test]
    fn written_times_land_at_or_just_before_their_millisecond() {
        // The grid step is tempo_us / WRITE_PPQ microseconds: 3125 at 20 BPM, 208 at 300.
        for bpm in [20.0, 37.0, 97.0, 120.0, 300.0] {
            let us = tempo_us(bpm);
            let step_ms = f64::from(us) / f64::from(WRITE_PPQ) / 1000.0;
            assert!(step_ms <= 3.125 + 1e-9, "{bpm} BPM: {step_ms} ms");
            for ms in (0..60_000u64).step_by(10) {
                let back = ms_to_tick(ms, us) as f64 * f64::from(us) / 1e6 / f64::from(WRITE_PPQ) * 1000.0;
                assert!(back <= ms as f64 + 1e-6 && back > ms as f64 - step_ms - 1e-6, "{bpm} BPM, {ms} ms read back at {back}");
            }
        }
    }
}
