//! Plan events as wire values and as a Standard MIDI File, a check for controls that trail their
//! note, a guard on what a file may write, and a separate scan of a written file.
//!
//! An event is a time in seconds, a panel and one of three things: a key that starts, a key that
//! is released, or a control with its value in the app's units (a knob 0 to 1, semitones, cents,
//! a switch or a selector name). Panel 0 is the mixer, whose three volumes carry their raw
//! control value.
//!
//! The field names and encodings are the app's own (`crates/ps3300-core/src/cc.rs` and
//! `codec.rs`). The file is the kind `play_midi_file` plays with `channel_routing` true: LEFT,
//! CENTER and RIGHT on MIDI channels 1 to 3, the mixer on channel 1, one tick a millisecond.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use crate::dsp::round_half_even;

/// The grid control changes are sent on, seconds.
pub const TICK_S: f64 = 0.010;

/// A control this package can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    FineCents,
    CoarseSemitones,
    SgModMg1,
    Cutoff,
    Peak,
    EmAttack,
    EmDecay,
    EmSustain,
    EmRelease,
    ResoIntensity,
    Reso1,
    Reso2,
    Reso3,
    AmpMod,
    Mg1Freq,
    SgWaveform,
    Mg1Waveform,
    Scale,
    SgModOn,
    AmpModOn,
    Vol1,
    Vol2,
    Vol3,
}

/// How a field's value becomes seven bits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Encoding {
    /// A knob from 0 to 1.
    Unit,
    /// Full travel either side of the middle value 64, in the field's own unit.
    Bipolar(f64),
    Switch,
    /// Selector positions in control value order.
    Select(&'static [&'static str]),
    /// A mixer volume as its raw control value.
    Raw,
}

const SG_WAVEFORMS: [&str; 6] = ["triangle", "sawtooth", "rectangle_1", "rectangle_2", "pulse", "pwm"];
const SCALES: [&str; 4] = ["ft16", "ft8", "ft4", "ft2"];
const MG1_WAVEFORMS: [&str; 6] = ["triangle", "saw_1", "saw_2", "rectangle", "pink_noise", "white_noise"];

impl Field {
    /// Every panel field, in control number order.
    pub const PANEL: [Field; 20] = [
        Field::FineCents,
        Field::CoarseSemitones,
        Field::SgModMg1,
        Field::Cutoff,
        Field::Peak,
        Field::EmAttack,
        Field::EmDecay,
        Field::EmSustain,
        Field::EmRelease,
        Field::ResoIntensity,
        Field::Reso1,
        Field::Reso2,
        Field::Reso3,
        Field::AmpMod,
        Field::Mg1Freq,
        Field::SgWaveform,
        Field::Mg1Waveform,
        Field::Scale,
        Field::SgModOn,
        Field::AmpModOn,
    ];
    /// The three mixer volumes.
    pub const MIXER: [Field; 3] = [Field::Vol1, Field::Vol2, Field::Vol3];

    /// The app's name for the field.
    pub fn name(self) -> &'static str {
        match self {
            Field::FineCents => "fine_cents",
            Field::CoarseSemitones => "coarse_semitones",
            Field::SgModMg1 => "sg_mod_mg1",
            Field::Cutoff => "cutoff",
            Field::Peak => "peak",
            Field::EmAttack => "em_attack",
            Field::EmDecay => "em_decay",
            Field::EmSustain => "em_sustain",
            Field::EmRelease => "em_release",
            Field::ResoIntensity => "reso_intensity",
            Field::Reso1 => "reso_1",
            Field::Reso2 => "reso_2",
            Field::Reso3 => "reso_3",
            Field::AmpMod => "amp_mod",
            Field::Mg1Freq => "mg1_freq",
            Field::SgWaveform => "sg_waveform",
            Field::Mg1Waveform => "mg1_waveform",
            Field::Scale => "scale",
            Field::SgModOn => "sg_mod_on",
            Field::AmpModOn => "amp_mod_on",
            Field::Vol1 => "vol1",
            Field::Vol2 => "vol2",
            Field::Vol3 => "vol3",
        }
    }

    /// The field of this name, if the package has a control number for it.
    pub fn from_name(name: &str) -> Option<Field> {
        Field::PANEL.iter().chain(&Field::MIXER).copied().find(|field| field.name() == name)
    }

    /// The control number the field goes out on.
    pub fn number(self) -> u8 {
        match self {
            Field::FineCents => 34,
            Field::CoarseSemitones => 35,
            Field::SgModMg1 => 36,
            Field::Cutoff => 39,
            Field::Peak => 40,
            Field::EmAttack => 45,
            Field::EmDecay => 46,
            Field::EmSustain => 47,
            Field::EmRelease => 48,
            Field::ResoIntensity => 50,
            Field::Reso1 => 51,
            Field::Reso2 => 52,
            Field::Reso3 => 53,
            Field::AmpMod => 54,
            Field::Mg1Freq => 55,
            Field::SgWaveform => 88,
            Field::Mg1Waveform => 89,
            Field::Scale => 90,
            Field::SgModOn => 92,
            Field::AmpModOn => 95,
            Field::Vol1 => 22,
            Field::Vol2 => 23,
            Field::Vol3 => 24,
        }
    }

    pub fn is_mixer(self) -> bool {
        matches!(self, Field::Vol1 | Field::Vol2 | Field::Vol3)
    }

    /// The mixer volume of a panel, 1 to 3.
    pub fn volume(panel: u8) -> Field {
        Field::MIXER[usize::from(panel.clamp(1, 3)) - 1]
    }

    /// The knob of a panel's resonator, counted from 0.
    pub fn reso(band: usize) -> Field {
        [Field::Reso1, Field::Reso2, Field::Reso3][band.min(2)]
    }

    fn encoding(self) -> Encoding {
        match self {
            Field::FineCents => Encoding::Bipolar(100.0),
            Field::CoarseSemitones => Encoding::Bipolar(7.0),
            Field::SgWaveform => Encoding::Select(&SG_WAVEFORMS),
            Field::Mg1Waveform => Encoding::Select(&MG1_WAVEFORMS),
            Field::Scale => Encoding::Select(&SCALES),
            Field::SgModOn | Field::AmpModOn => Encoding::Switch,
            Field::Vol1 | Field::Vol2 | Field::Vol3 => Encoding::Raw,
            _ => Encoding::Unit,
        }
    }
}

/// What a control is set to, in the field's own unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Switch(bool),
    Name(&'static str),
}

/// What happens at an event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// A key is released.
    Off(u8),
    Control(Field, Value),
    /// A key starts.
    On(u8),
}

impl What {
    /// The place within one millisecond: a release goes first and a start last, so a knob moves
    /// between them.
    fn order(&self) -> u8 {
        match self {
            What::Off(_) => 0,
            What::Control(..) => 1,
            What::On(_) => 2,
        }
    }
}

/// One thing the synth is told, at a time on the file's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Seconds.
    pub t: f64,
    /// 1 to 3, or 0 for the mixer.
    pub panel: u8,
    pub what: What,
}

/// A control change event: panel 1 to 3, or 0 for a mixer volume.
pub fn control(t: f64, panel: u8, field: Field, value: Value) -> Event {
    Event { t, panel, what: What::Control(field, value) }
}

/// The event that starts a key on a panel.
pub fn note_on(t: f64, panel: u8, key: u8) -> Event {
    Event { t, panel, what: What::On(key) }
}

/// The event that releases a key on a panel.
pub fn note_off(t: f64, panel: u8, key: u8) -> Event {
    Event { t, panel, what: What::Off(key) }
}

/// Why events could not become wire values or a file, or why a file was not read.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// A selector has no position of this name.
    NoPosition { field: Field, name: String },
    /// A value of a kind its field does not take.
    WrongKind { field: Field },
    /// A panel was given a mixer volume, or the mixer a panel field.
    NoSuchControl { panel: u8, field: Field },
    NoPanel(u8),
    /// An event before the file starts.
    BeforeStart,
    /// A file would write a control it must leave alone.
    Protected(String),
    /// A file would move a panel's control just after starting a note on that panel.
    Late(String),
    /// Bytes that are not a control file of this package.
    NotAFile(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoPosition { field, name } => write!(f, "{} has no position '{name}'", field.name()),
            Error::WrongKind { field } => write!(f, "{} was given a value of the wrong kind", field.name()),
            Error::NoSuchControl { panel: 0, field } => {
                write!(f, "panel 0 is the mixer and has no field '{}'", field.name())
            }
            Error::NoSuchControl { field, .. } => write!(f, "a panel has no field '{}'", field.name()),
            Error::NoPanel(panel) => write!(f, "no panel {panel}"),
            Error::BeforeStart => f.write_str("an event before the file starts"),
            Error::Protected(what) | Error::Late(what) => f.write_str(what),
            Error::NotAFile(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Error {}

fn seven_bits(value: f64) -> u8 {
    // Python's min and max keep their first argument when the other is not a number.
    let capped = if value < 127.0 { value } else { 127.0 };
    (if capped > 0.0 { capped } else { 0.0 }) as u8
}

/// The 7-bit control value that carries `value` for this field.
pub fn to_cc(field: Field, value: Value) -> Result<u8, Error> {
    match (field.encoding(), value) {
        (Encoding::Raw, Value::Number(number)) => Ok(seven_bits(round_half_even(number))),
        (Encoding::Switch, Value::Switch(on)) => Ok(if on { 127 } else { 0 }),
        (Encoding::Switch, Value::Number(number)) => Ok(if number != 0.0 { 127 } else { 0 }),
        (Encoding::Select(names), Value::Name(name)) => {
            let at = names
                .iter()
                .position(|known| *known == name)
                .ok_or_else(|| Error::NoPosition { field, name: name.to_string() })?;
            Ok(round_half_even(at as f64 * 127.0 / (names.len() - 1) as f64) as u8)
        }
        (Encoding::Bipolar(travel), Value::Number(number)) => {
            // 63 steps above the middle and 64 below it.
            let share = number / travel;
            let share = if share < 1.0 { share } else { 1.0 };
            let share = if share > -1.0 { share } else { -1.0 };
            Ok(seven_bits(round_half_even(64.0 + share * if share >= 0.0 { 63.0 } else { 64.0 })))
        }
        (Encoding::Unit, Value::Number(number)) => {
            let unit = if number < 1.0 { number } else { 1.0 };
            let unit = if unit > 0.0 { unit } else { 0.0 };
            Ok(seven_bits(round_half_even(unit * 127.0)))
        }
        _ => Err(Error::WrongKind { field }),
    }
}

/// What a 7-bit control value means for this field, in the field's own unit.
pub fn from_cc(field: Field, cc: u8) -> Value {
    match field.encoding() {
        Encoding::Raw => Value::Number(f64::from(cc)),
        Encoding::Switch => Value::Switch(cc >= 64),
        Encoding::Select(names) => Value::Name(names[(names.len() - 1).min(usize::from(cc) * names.len() / 128)]),
        Encoding::Bipolar(travel) => {
            let steps = f64::from(cc) - 64.0;
            Value::Number(if cc >= 64 { steps / 63.0 * travel } else { steps / 64.0 * travel })
        }
        Encoding::Unit => Value::Number(f64::from(cc) / 127.0),
    }
}

/// A number rounded to so many decimal places, as Python's `round` rounds it.
pub fn round_to(x: f64, places: usize) -> f64 {
    format!("{x:.places$}").parse().unwrap_or(x)
}

/// The control values a synth already holds, by (panel, field).
pub type Held = HashMap<(u8, Field), u8>;

/// What reaches the synth: control changes as 7-bit values, one value a control in each 10 ms
/// slot, with a value the control already holds dropped. Notes keep their millisecond.
///
/// The slots are counted on a grid moved `lead_s` early, as the events themselves were. So a
/// control change planned on a frame keeps the millisecond its plan gave it, and leaves with the
/// note it was planned with, not after it.
///
/// `start`: what the setup patch has already set. `lead_s`: how early the events were sent.
pub fn quantize(events: &[Event], start: &Held, lead_s: f64) -> Result<Vec<Event>, Error> {
    let mut held = start.clone();
    let mut changes: Vec<&Event> = events.iter().filter(|event| matches!(event.what, What::Control(..))).collect();
    changes.sort_by(|a, b| a.t.total_cmp(&b.t));
    // The last value a control gets in a slot wins, in the place its first one took.
    type Changes = Vec<((u8, Field), u8)>;
    let mut slots: BTreeMap<i64, Changes> = BTreeMap::new();
    for event in changes {
        let What::Control(field, value) = event.what else { continue };
        let slot = round_half_even((event.t + lead_s) / TICK_S) as i64;
        let cc = to_cc(field, value)?;
        let taken = slots.entry(slot).or_default();
        match taken.iter_mut().find(|(control, _)| *control == (event.panel, field)) {
            Some(place) => place.1 = cc,
            None => taken.push(((event.panel, field), cc)),
        }
    }
    let mut out = Vec::new();
    for (slot, taken) in &slots {
        for &((panel, field), cc) in taken {
            if held.get(&(panel, field)) == Some(&cc) {
                continue;
            }
            held.insert((panel, field), cc);
            out.push(control(round_to(*slot as f64 * TICK_S - lead_s, 3), panel, field, from_cc(field, cc)));
        }
    }
    for event in events {
        if !matches!(event.what, What::Control(..)) {
            out.push(Event { t: round_to(event.t, 3), ..*event });
        }
    }
    out.sort_by(|a, b| round_to(a.t, 4).total_cmp(&round_to(b.t, 4)).then(a.what.order().cmp(&b.what.order())));
    Ok(out)
}

/// A panel control that lands just after a note of its panel started.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Late {
    pub panel: u8,
    pub note_s: f64,
    pub control_s: f64,
    pub field: Field,
}

impl fmt::Display for Late {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {:?}, {:?}, '{}')", self.panel, self.note_s, self.control_s, self.field.name())
    }
}

/// The panel controls of quantized events that land 1 to 5 ms after a note-on of their panel.
///
/// A control planned with a note must leave before the note, or the note starts with the knobs
/// where the last sound left them. A writer that put control changes back on the unmoved 10 ms
/// grid would send them after their notes by the events' lead: this finds that. A mixer volume is
/// no panel control and is not looked at.
pub fn late_controls(events: &[Event]) -> Vec<Late> {
    let mut out = Vec::new();
    for panel in 1..=3u8 {
        let mut starts: Vec<f64> =
            events.iter().filter(|e| e.panel == panel && matches!(e.what, What::On(_))).map(|e| e.t).collect();
        starts.sort_by(f64::total_cmp);
        let mut changes: Vec<(f64, Field)> = events
            .iter()
            .filter(|e| e.panel == panel)
            .filter_map(|e| if let What::Control(field, _) = e.what { Some((e.t, field)) } else { None })
            .collect();
        changes.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.name().cmp(b.1.name())));
        let mut first = 0;
        for &t in &starts {
            while first < changes.len() && changes[first].0 < t + 0.0005 {
                first += 1;
            }
            let mut at = first;
            while at < changes.len() && changes[at].0 <= t + 0.0055 {
                out.push(Late { panel, note_s: t, control_s: changes[at].0, field: changes[at].1 });
                at += 1;
            }
        }
    }
    out
}

/// LEFT's RESONANCE INT and RIGHT's CUTOFF, as (channel from 0, control).
const NEVER: [(u8, u8); 2] = [(0, 50), (2, 39)];
/// The three mixer volumes, the only controls under 29 a file may write.
const MIXER_OK: [u8; 3] = [22, 23, 24];

/// Whether no panel may be sent this control.
///
/// The player's own sound holds these controls at 10-bit positions between two 7-bit steps, so a
/// control change could not put them back exactly afterwards. On every panel: PWM, DLPF MOD EXT,
/// KBD VOLUME BALANCE, AMP MOD, MG2 FREQ and the twelve TEMPERAMENT pots.
fn never_on_a_panel(number: u8) -> bool {
    matches!(number, 33 | 44 | 49 | 54 | 56 | 57..=62 | 80..=85)
}

/// Refuse a control change the file must not carry. `channel` counts from 0.
pub fn check_wire(channel: u8, number: u8) -> Result<(), Error> {
    if MIXER_OK.contains(&number) {
        if channel != 0 {
            return Err(Error::Protected("mixer volume off the global channel".to_string()));
        }
        return Ok(());
    }
    if number <= 28 {
        return Err(Error::Protected(format!("mixer control {number} is not a volume")));
    }
    if never_on_a_panel(number) || NEVER.contains(&(channel, number)) {
        return Err(Error::Protected(format!("control {number} on channel {} cannot be put back exactly", channel + 1)));
    }
    Ok(())
}

/// A number as a MIDI variable-length quantity.
fn vlq(mut number: u32, into: &mut Vec<u8>) {
    let mut bytes = vec![(number & 0x7f) as u8];
    number >>= 7;
    while number > 0 {
        bytes.push((number & 0x7f) as u8 | 0x80);
        number >>= 7;
    }
    into.extend(bytes.iter().rev());
}

/// An MTrk chunk from (millisecond, order within it, bytes) messages.
fn track(messages: &mut [(u32, u8, [u8; 3])], into: &mut Vec<u8>) {
    messages.sort_by_key(|message| (message.0, message.1));
    let mut body = Vec::with_capacity(messages.len() * 4 + 4);
    let mut last = 0;
    for (ms, _, raw) in messages.iter() {
        vlq(ms - last, &mut body);
        body.extend_from_slice(raw);
        last = *ms;
    }
    body.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
    into.extend_from_slice(b"MTrk");
    into.extend_from_slice(&(body.len() as u32).to_be_bytes());
    into.extend(body);
}

/// One channel message of a file with the track and the millisecond it falls on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Message {
    pub tick: u32,
    pub status: u8,
    pub first: u8,
    /// None for a message of one data byte.
    pub second: Option<u8>,
}

/// A wire message of a track: its time in ms, its rank among those of the same time (a key let go,
/// then a control, then a key pressed), and its bytes.
pub type Wire = (u32, u8, [u8; 3]);

/// The wire messages of quantized events, a list for each of the file's three tracks.
///
/// Every control change passes [`check_wire`] first, so a protected control stops here.
pub fn wire(events: &[Event]) -> Result<[Vec<Wire>; 3], Error> {
    let mut tracks: [Vec<Wire>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for event in events {
        let ms = round_half_even(event.t * 1000.0);
        if ms < 0.0 {
            return Err(Error::BeforeStart);
        }
        let ms = ms as u32;
        let panel = event.panel;
        match event.what {
            What::Control(field, value) if panel == 0 => {
                if !field.is_mixer() {
                    return Err(Error::NoSuchControl { panel, field });
                }
                check_wire(0, field.number())?;
                tracks[0].push((ms, 1, [0xb0, field.number(), to_cc(field, value)?]));
            }
            _ if !(1..=3).contains(&panel) => return Err(Error::NoPanel(panel)),
            What::Control(field, value) => {
                if field.is_mixer() {
                    return Err(Error::NoSuchControl { panel, field });
                }
                check_wire(panel - 1, field.number())?;
                tracks[usize::from(panel) - 1].push((ms, 1, [0xb0 | (panel - 1), field.number(), to_cc(field, value)?]));
            }
            What::On(key) => tracks[usize::from(panel) - 1].push((ms, 2, [0x90 | (panel - 1), key, 100])),
            What::Off(key) => tracks[usize::from(panel) - 1].push((ms, 0, [0x80 | (panel - 1), key, 0])),
        }
    }
    Ok(tracks)
}

/// Quantized events as a Standard MIDI File: format 1, a tempo track, then one track a panel.
///
/// One tick is 1 ms (500 ticks a quarter at 120 BPM).
pub fn smf_bytes(events: &[Event]) -> Result<Vec<u8>, Error> {
    let mut tracks = wire(events)?;
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    for field in [1u16, 4, 500] {
        data.extend_from_slice(&field.to_be_bytes());
    }
    let tempo = [0x00, 0xff, 0x51, 0x03, 0x07, 0xa1, 0x20, 0x00, 0xff, 0x2f, 0x00];
    data.extend_from_slice(b"MTrk");
    data.extend_from_slice(&(tempo.len() as u32).to_be_bytes());
    data.extend_from_slice(&tempo);
    for messages in &mut tracks {
        track(messages, &mut data);
    }
    Ok(data)
}

/// How much quantized events hold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Counts {
    pub notes: usize,
    pub ccs: usize,
    /// The time of the last event.
    pub seconds: f64,
    /// The most control changes in one 10 ms tick, which the app's sender takes at most 35 of.
    pub most_ccs_in_a_tick: usize,
}

pub fn counts(events: &[Event]) -> Counts {
    let mut last_ms = 0.0f64;
    let mut per_tick: BTreeMap<i64, usize> = BTreeMap::new();
    let (mut notes, mut ccs) = (0, 0);
    for event in events {
        last_ms = last_ms.max(round_half_even(event.t * 1000.0));
        match event.what {
            What::Control(..) => {
                ccs += 1;
                *per_tick.entry(round_half_even(event.t / TICK_S) as i64).or_default() += 1;
            }
            What::On(_) => notes += 1,
            What::Off(_) => {}
        }
    }
    Counts {
        notes,
        ccs,
        seconds: round_to(last_ms / 1000.0, 3),
        most_ccs_in_a_tick: per_tick.values().copied().max().unwrap_or(0),
    }
}

// The scan below shares nothing with the writer above: it walks the bytes itself and has its own
// list, so a mistake in the writer's tables or guard cannot hide from it.

/// Whether the scan counts a control as protected, as (channel from 1, control): LEFT's
/// RESONANCE INT, RIGHT's CUTOFF, PWM on LEFT and CENTER, and on every panel DLPF MOD EXT, KBD
/// VOLUME BALANCE, AMP MOD, MG2 FREQ, the twelve TEMPERAMENT pots and the mixer's S&H clock and
/// envelope times.
pub fn scan_protects(channel: u8, number: u8) -> bool {
    if matches!((channel, number), (1, 50) | (3, 39) | (1, 33) | (2, 33)) {
        return true;
    }
    (1..=3).contains(&channel) && matches!(number, 44 | 49 | 54 | 56 | 57..=62 | 80..=85 | 25..=28)
}

/// Every channel message of a control file, track by track.
///
/// It reads the files this package writes: a 14-byte header, then tracks of channel messages and
/// short meta events. It refuses anything else it would have to guess at.
pub fn read_messages(data: &[u8]) -> Result<Vec<Vec<Message>>, Error> {
    if data.len() < 14 || &data[..4] != b"MThd" {
        return Err(Error::NotAFile("not a Standard MIDI File"));
    }
    let mut tracks = Vec::new();
    let mut at = 14;
    while at < data.len() {
        if at + 8 > data.len() || &data[at..at + 4] != b"MTrk" {
            return Err(Error::NotAFile("a chunk after the header is not a track"));
        }
        let length = u32::from_be_bytes([data[at + 4], data[at + 5], data[at + 6], data[at + 7]]) as usize;
        let body = data.get(at + 8..at + 8 + length).ok_or(Error::NotAFile("a track is cut short"))?;
        tracks.push(track_messages(body)?);
        at += 8 + length;
    }
    Ok(tracks)
}

/// The channel messages of one track's bytes, each with the tick it falls on.
fn track_messages(body: &[u8]) -> Result<Vec<Message>, Error> {
    const CUT: Error = Error::NotAFile("a track ends inside a message");
    let byte = |i: usize| body.get(i).copied().ok_or(CUT);
    let mut out = Vec::new();
    let (mut i, mut tick, mut status) = (0usize, 0u32, 0u8);
    while i < body.len() {
        let mut delta = 0u32;
        while byte(i)? & 0x80 != 0 {
            delta = (delta << 7) | u32::from(byte(i)? & 0x7f);
            i += 1;
        }
        tick += (delta << 7) | u32::from(byte(i)?);
        i += 1;
        let first = byte(i)?;
        if first == 0xff {
            let length = byte(i + 2)?;
            if length & 0x80 != 0 {
                return Err(Error::NotAFile("a meta event longer than 127 bytes"));
            }
            i += 3 + usize::from(length);
            continue;
        }
        if first & 0x80 != 0 {
            status = first;
            i += 1;
        }
        let kind = status & 0xf0;
        if !matches!(kind, 0x80 | 0x90 | 0xa0 | 0xb0 | 0xc0 | 0xd0 | 0xe0) {
            return Err(Error::NotAFile("a message that is not a channel message"));
        }
        if matches!(kind, 0xc0 | 0xd0) {
            out.push(Message { tick, status, first: byte(i)?, second: None });
            i += 1;
        } else {
            out.push(Message { tick, status, first: byte(i)?, second: Some(byte(i + 1)?) });
            i += 2;
        }
    }
    Ok(out)
}

/// What a scan found in a file. Channels count from 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// The controls written on each channel.
    pub controls: BTreeMap<u8, Vec<u8>>,
    /// The notes started on each channel that carries notes.
    pub notes: BTreeMap<u8, usize>,
    /// The protected controls among those written, as (channel, control), which must be none.
    pub protected: Vec<(u8, u8)>,
}

/// A look at a written file before it plays, independent of the writer.
pub fn scan(data: &[u8]) -> Result<Scan, Error> {
    let mut written: BTreeSet<(u8, u8)> = BTreeSet::new();
    let mut found = Scan::default();
    for messages in read_messages(data)? {
        for message in messages {
            let kind = message.status & 0xf0;
            let channel = (message.status & 0x0f) + 1;
            if kind == 0xb0 {
                written.insert((channel, message.first));
            } else if kind == 0x90 || kind == 0x80 {
                let starts = kind == 0x90 && message.second.is_some_and(|velocity| velocity > 0);
                *found.notes.entry(channel).or_default() += usize::from(starts);
            }
        }
    }
    for &(channel, number) in &written {
        found.controls.entry(channel).or_default().push(number);
        if scan_protects(channel, number) {
            found.protected.push((channel, number));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Value::{Name, Number, Switch};

    const LEFT: u8 = 1;
    const CENTER: u8 = 2;
    const RIGHT: u8 = 3;
    /// What no file may write on any panel.
    const PANEL_PROTECTED: [u8; 17] = [33, 44, 49, 54, 56, 57, 58, 59, 60, 61, 62, 80, 81, 82, 83, 84, 85];

    /// A one-track file from (status, first, second) messages a millisecond apart, built without
    /// the writer.
    fn by_hand(messages: &[(u8, u8, u8)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (status, first, second) in messages {
            body.extend_from_slice(&[1, *status, *first, *second]);
        }
        body.extend_from_slice(&[0x00, 0xff, 0x2f, 0x00]);
        let mut data = b"MThd".to_vec();
        data.extend_from_slice(&[0, 0, 0, 6, 0, 1, 0, 1, 0x01, 0xf4]);
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(body.len() as u32).to_be_bytes());
        data.extend(body);
        data
    }

    /// Every channel message of a file as (tick, channel from 1, kind, first, second).
    fn messages_of(data: &[u8]) -> Vec<(u32, u8, u8, u8, Option<u8>)> {
        read_messages(data)
            .expect("a file")
            .into_iter()
            .flatten()
            .map(|m| (m.tick, (m.status & 0x0f) + 1, m.status & 0xf0, m.first, m.second))
            .collect()
    }

    fn sent(field: Field, value: Value) -> u8 {
        to_cc(field, value).expect("a value the field takes")
    }

    #[test]
    fn a_knob_spans_0_to_127() {
        for (value, wire) in [(0.0, 0), (1.0, 127), (0.25, 32), (0.5, 64), (0.3, 38), (-0.2, 0), (1.7, 127)] {
            assert_eq!(sent(Field::Cutoff, Number(value)), wire, "{value}");
        }
        assert_eq!(from_cc(Field::Cutoff, 0), Number(0.0));
        assert_eq!(from_cc(Field::Cutoff, 127), Number(1.0));
        assert_eq!(from_cc(Field::Cutoff, 38), Number(38.0 / 127.0));
    }

    #[test]
    fn a_bipolar_field_has_63_steps_up_and_64_down() {
        for (field, travel) in [(Field::CoarseSemitones, 7.0), (Field::FineCents, 100.0)] {
            assert_eq!(sent(field, Number(0.0)), 64);
            assert_eq!(sent(field, Number(travel)), 127);
            assert_eq!(sent(field, Number(-travel)), 0);
            assert_eq!(sent(field, Number(travel * 21.0 / 63.0)), 64 + 21);
            assert_eq!(sent(field, Number(-travel * 21.0 / 64.0)), 64 - 21);
            assert_eq!(sent(field, Number(2.0 * travel)), 127);
            assert_eq!(sent(field, Number(-2.0 * travel)), 0);
            assert_eq!(from_cc(field, 64), Number(0.0));
            assert_eq!(from_cc(field, 127), Number(travel));
            assert_eq!(from_cc(field, 0), Number(-travel));
            assert_eq!(from_cc(field, 65), Number(1.0 / 63.0 * travel));
            assert_eq!(from_cc(field, 63), Number(-1.0 / 64.0 * travel));
        }
    }

    #[test]
    fn switches_and_selectors_take_their_positions() {
        for field in [Field::SgModOn, Field::AmpModOn] {
            assert_eq!((sent(field, Switch(true)), sent(field, Switch(false))), (127, 0));
            assert_eq!(from_cc(field, 64), Switch(true));
            assert_eq!(from_cc(field, 63), Switch(false));
        }
        for (name, wire) in [("ft16", 0), ("ft8", 42), ("ft4", 85), ("ft2", 127)] {
            assert_eq!(sent(Field::Scale, Name(name)), wire);
        }
        for value in 0..128u8 {
            assert_eq!(from_cc(Field::Scale, value), Name(SCALES[usize::from(value) / 32]));
        }
        assert_eq!(
            to_cc(Field::Scale, Name("ft32")),
            Err(Error::NoPosition { field: Field::Scale, name: "ft32".to_string() })
        );
        assert_eq!(SG_WAVEFORMS.map(|name| sent(Field::SgWaveform, Name(name))), [0, 25, 51, 76, 102, 127]);
        assert_eq!(MG1_WAVEFORMS.map(|name| sent(Field::Mg1Waveform, Name(name))), [0, 25, 51, 76, 102, 127]);
        assert_eq!(
            [0, 21, 22, 102, 127].map(|value| from_cc(Field::Mg1Waveform, value)),
            ["triangle", "triangle", "saw_1", "pink_noise", "white_noise"].map(Name)
        );
        assert_eq!(to_cc(Field::Cutoff, Name("sawtooth")), Err(Error::WrongKind { field: Field::Cutoff }));
    }

    #[test]
    fn a_mixer_volume_is_its_raw_value() {
        for (value, wire) in [(0.0, 0), (77.0, 77), (127.0, 127), (63.6, 64), (-5.0, 0), (300.0, 127)] {
            assert_eq!(sent(Field::Vol2, Number(value)), wire);
        }
        assert_eq!(from_cc(Field::Vol2, 77), Number(77.0));
    }

    #[test]
    fn every_7_bit_value_comes_back() {
        for field in Field::PANEL.into_iter().chain(Field::MIXER) {
            for value in 0..128u8 {
                let back = sent(field, from_cc(field, value));
                if matches!(field.encoding(), Encoding::Select(_) | Encoding::Switch) {
                    // A selector or a switch has fewer positions than values: the position comes back.
                    assert_eq!(from_cc(field, back), from_cc(field, value), "{field:?} {value}");
                } else {
                    assert_eq!(back, value, "{field:?} {value}");
                }
            }
        }
    }

    #[test]
    fn each_field_goes_out_on_its_own_control_number() {
        // The app's control numbers (crates/ps3300-core/src/cc.rs), written out here so that a
        // slip in the table above shows.
        let numbers = [
            ("fine_cents", 34),
            ("coarse_semitones", 35),
            ("sg_mod_mg1", 36),
            ("cutoff", 39),
            ("peak", 40),
            ("em_attack", 45),
            ("em_decay", 46),
            ("em_sustain", 47),
            ("em_release", 48),
            ("reso_intensity", 50),
            ("reso_1", 51),
            ("reso_2", 52),
            ("reso_3", 53),
            ("amp_mod", 54),
            ("mg1_freq", 55),
            ("sg_waveform", 88),
            ("mg1_waveform", 89),
            ("scale", 90),
            ("sg_mod_on", 92),
            ("amp_mod_on", 95),
            ("vol1", 22),
            ("vol2", 23),
            ("vol3", 24),
        ];
        assert_eq!(numbers.len(), Field::PANEL.len() + Field::MIXER.len());
        for (name, number) in numbers {
            let field = Field::from_name(name).expect(name);
            assert_eq!((field.name(), field.number()), (name, number));
        }
        assert_eq!(Field::from_name("sg_mod_ext"), None);
        assert_eq!(Field::from_name("pwm"), None);
        let wire_of = |panel: u8, field: Field, value: Value| {
            let found = messages_of(&smf_bytes(&[control(0.0, panel, field, value)]).expect("a file"));
            assert_eq!(found.len(), 1);
            let (tick, channel, kind, number, value) = found[0];
            assert_eq!((tick, kind), (0, 0xb0));
            (channel, number, value.expect("two data bytes"))
        };
        assert_eq!(wire_of(RIGHT, Field::Scale, Name("ft4")), (3, 90, 85));
        assert_eq!(wire_of(CENTER, Field::SgModOn, Switch(true)), (2, 92, 127));
        assert_eq!(wire_of(LEFT, Field::CoarseSemitones, Number(-3.5)), (1, 35, 32));
        assert_eq!(wire_of(LEFT, Field::FineCents, Number(50.0)), (1, 34, 96));
        assert_eq!(wire_of(CENTER, Field::Cutoff, Number(0.5)), (2, 39, 64));
        for (field, number) in [(Field::Vol1, 22), (Field::Vol2, 23), (Field::Vol3, 24)] {
            assert_eq!(wire_of(0, field, Number(77.0)), (1, number, 77));
        }
        let refused = [
            (CENTER, Field::Vol1, Number(5.0)),
            (0, Field::Cutoff, Number(0.5)),
            (4, Field::Cutoff, Number(0.5)),
        ];
        for (panel, field, value) in refused {
            assert!(smf_bytes(&[control(0.0, panel, field, value)]).is_err(), "{panel} {field:?}");
        }
    }

    fn brief(events: &[Event]) -> Vec<(f64, &'static str)> {
        events
            .iter()
            .map(|event| {
                let kind = match event.what {
                    What::Off(_) => "off",
                    What::Control(field, _) => field.name(),
                    What::On(_) => "on",
                };
                (event.t, kind)
            })
            .collect()
    }

    #[test]
    fn with_no_lead_control_changes_land_on_the_10_ms_grid_and_notes_keep_their_millisecond() {
        let events = [
            control(0.196, LEFT, Field::Cutoff, Number(0.5)),
            note_on(0.196, LEFT, 60),
            note_off(0.296, LEFT, 60),
        ];
        let out = quantize(&events, &Held::new(), 0.0).expect("events");
        assert_eq!(brief(&out), vec![(0.196, "on"), (0.2, "cutoff"), (0.296, "off")]);
    }

    #[test]
    fn told_the_lead_each_control_change_keeps_its_planned_millisecond() {
        // Three frames planned at 200, 210 and 220 ms, every event sent 4 ms early.
        let events = [
            control(0.196, LEFT, Field::Cutoff, Number(0.5)),
            note_on(0.196, LEFT, 60),
            control(0.206, LEFT, Field::Cutoff, Number(0.6)),
            control(0.206, 0, Field::Vol1, Number(50.0)),
            control(0.216, LEFT, Field::Cutoff, Number(0.7)),
            note_off(0.216, LEFT, 60),
        ];
        let out = quantize(&events, &Held::new(), 0.004).expect("events");
        assert_eq!(
            brief(&out),
            vec![(0.196, "cutoff"), (0.196, "on"), (0.206, "cutoff"), (0.206, "vol1"), (0.216, "off"), (0.216, "cutoff")]
        );
        let values: Vec<u8> = out
            .iter()
            .filter_map(|event| if let What::Control(field, value) = event.what { Some(sent(field, value)) } else { None })
            .collect();
        assert_eq!(values, vec![64, 76, 50, 89]);
        // A control change planned between two frames goes to the nearer frame's millisecond.
        let between = [control(0.199, LEFT, Field::Cutoff, Number(0.5)), control(0.203, LEFT, Field::Peak, Number(0.5))];
        let out = quantize(&between, &Held::new(), 0.004).expect("events");
        assert_eq!(brief(&out), vec![(0.196, "cutoff"), (0.206, "peak")]);
    }

    #[test]
    fn the_last_value_in_a_tick_wins_and_a_held_value_is_dropped() {
        let events = [
            control(0.100, LEFT, Field::Cutoff, Number(0.2)),
            control(0.104, LEFT, Field::Cutoff, Number(0.5)),
            control(0.110, LEFT, Field::Cutoff, Number(0.5)),
            control(0.120, LEFT, Field::Cutoff, Number(1.0)),
        ];
        let as_sent = |out: Vec<Event>| -> Vec<(f64, u8)> {
            out.iter()
                .map(|event| match event.what {
                    What::Control(field, value) => (event.t, sent(field, value)),
                    _ => (event.t, 255),
                })
                .collect()
        };
        assert_eq!(as_sent(quantize(&events, &Held::new(), 0.0).expect("events")), vec![(0.1, 64), (0.12, 127)]);
        let held = Held::from([((LEFT, Field::Cutoff), 64)]);
        assert_eq!(as_sent(quantize(&events, &held, 0.0).expect("events")), vec![(0.12, 127)]);
    }

    #[test]
    fn in_one_millisecond_a_release_goes_first_and_a_start_last() {
        let events =
            [note_on(0.3, LEFT, 62), control(0.3, LEFT, Field::Cutoff, Number(0.5)), note_off(0.3, LEFT, 60)];
        let out = quantize(&events, &Held::new(), 0.0).expect("events");
        assert_eq!(brief(&out).iter().map(|pair| pair.1).collect::<Vec<_>>(), vec!["off", "cutoff", "on"]);
    }

    #[test]
    fn a_panel_control_1_to_5_ms_after_a_note_on_of_its_panel_is_found() {
        let note = 0.196;
        let events = [
            control(0.190, LEFT, Field::Cutoff, Number(0.1)), // before the note
            control(note, LEFT, Field::Cutoff, Number(0.2)),  // in the note's own millisecond
            note_on(note, LEFT, 60),
            control(0.197, LEFT, Field::Cutoff, Number(0.3)), // 1 ms after
            control(0.200, LEFT, Field::Reso1, Number(0.4)),
            control(0.201, LEFT, Field::Cutoff, Number(0.5)),   // 5 ms after
            control(0.202, LEFT, Field::Cutoff, Number(0.6)),   // 6 ms after
            control(0.198, CENTER, Field::Cutoff, Number(0.7)), // another panel
            control(0.198, 0, Field::Vol1, Number(50.0)),       // a mixer volume
            note_off(0.230, LEFT, 60),                          // a release is no start
            control(0.232, LEFT, Field::Cutoff, Number(0.8)),
        ];
        let late = |control_s: f64, field: Field| Late { panel: LEFT, note_s: note, control_s, field };
        assert_eq!(
            late_controls(&events),
            vec![late(0.197, Field::Cutoff), late(0.2, Field::Reso1), late(0.201, Field::Cutoff)]
        );
        let on_center = [note_on(0.3, CENTER, 60), control(0.304, CENTER, Field::SgModOn, Switch(false))];
        assert_eq!(
            late_controls(&on_center),
            vec![Late { panel: CENTER, note_s: 0.3, control_s: 0.304, field: Field::SgModOn }]
        );
        assert_eq!(late_controls(&on_center)[0].to_string(), "(2, 0.3, 0.304, 'sg_mod_on')");
        let together = [control(0.3, RIGHT, Field::Reso1, Number(0.5)), note_on(0.3, RIGHT, 61)];
        assert!(late_controls(&together).is_empty());
    }

    #[test]
    fn the_guard_refuses_every_protected_control_and_passes_what_the_planner_writes() {
        let mut refused: Vec<(u8, u8)> = Vec::new();
        for channel in 1..=3u8 {
            refused.extend(PANEL_PROTECTED.iter().map(|&number| (channel, number)));
            refused.extend((0..29u8).filter(|number| !MIXER_OK.contains(number)).map(|number| (channel, number)));
        }
        refused.extend([(LEFT, 50), (RIGHT, 39), (2, 22), (2, 23), (2, 24), (3, 22), (3, 23), (3, 24)]);
        for (channel, number) in refused {
            assert!(matches!(check_wire(channel - 1, number), Err(Error::Protected(_))), "channel {channel} control {number}");
        }
        let planner_writes: Vec<(u8, u8)> = [22, 23, 24, 34, 35, 39, 51, 52, 53]
            .map(|number| (LEFT, number))
            .into_iter()
            .chain([34, 35, 39, 51, 52, 53, 92].map(|number| (CENTER, number)))
            .chain([36, 50, 51, 52, 53, 88, 90].map(|number| (RIGHT, number)))
            .collect();
        for &(channel, number) in &planner_writes {
            assert_eq!(check_wire(channel - 1, number), Ok(()), "channel {channel} control {number}");
        }
        // The scan passes the same list and names nothing in it.
        let clean = scan(&by_hand(&planner_writes.iter().map(|&(c, n)| (0xb0 | (c - 1), n, 5)).collect::<Vec<_>>()));
        let clean = clean.expect("a file");
        assert!(clean.protected.is_empty());
        let mut seen: Vec<(u8, u8)> =
            clean.controls.iter().flat_map(|(channel, numbers)| numbers.iter().map(|number| (*channel, *number))).collect();
        seen.sort_unstable();
        let mut wanted = planner_writes.clone();
        wanted.sort_unstable();
        assert_eq!(seen, wanted);
    }

    #[test]
    fn the_writer_refuses_a_protected_field_by_name() {
        let refused = [
            (LEFT, Field::ResoIntensity),
            (RIGHT, Field::Cutoff),
            (LEFT, Field::AmpMod),
            (CENTER, Field::AmpMod),
            (RIGHT, Field::AmpMod),
        ];
        for (panel, field) in refused {
            let result = smf_bytes(&[control(0.0, panel, field, Number(0.5))]);
            assert!(matches!(result, Err(Error::Protected(_))), "panel {panel} {field:?}");
        }
        // The same fields on the other panels are written.
        let allowed =
            [(CENTER, Field::ResoIntensity), (RIGHT, Field::ResoIntensity), (LEFT, Field::Cutoff), (CENTER, Field::Cutoff)];
        for (panel, field) in allowed {
            let data = smf_bytes(&[control(0.0, panel, field, Number(0.5))]).expect("a file");
            assert_eq!(messages_of(&data).len(), 1);
        }
    }

    #[test]
    fn the_scan_names_each_protected_control_in_a_file() {
        // The scan's own list: PWM on LEFT and CENTER only, and of the mixer the S&H clock and
        // the envelope times.
        let mut names: Vec<(u8, u8)> = vec![(LEFT, 50), (RIGHT, 39), (LEFT, 33), (CENTER, 33)];
        for channel in 1..=3u8 {
            names.extend(PANEL_PROTECTED.iter().filter(|&&number| number != 33).map(|&number| (channel, number)));
            names.extend([25, 26, 27, 28].map(|number| (channel, number)));
        }
        let mut listed = 0;
        for channel in 0..=16u8 {
            for number in 0..128u8 {
                let named = names.contains(&(channel, number));
                assert_eq!(scan_protects(channel, number), named, "channel {channel} control {number}");
                listed += usize::from(named);
            }
        }
        assert_eq!(listed, names.len());
        for &(channel, number) in &names {
            let found = scan(&by_hand(&[(0xb0 | (channel - 1), number, 5), (0xb0, 22, 9)])).expect("a file");
            assert_eq!(found.protected, vec![(channel, number)]);
            assert!(found.controls[&channel].contains(&number));
        }
    }

    #[test]
    fn the_scan_counts_the_notes_that_start_and_refuses_what_it_cannot_read() {
        let file = by_hand(&[(0x90, 60, 100), (0x80, 60, 0), (0x91, 62, 100), (0x91, 62, 0), (0x92, 64, 100)]);
        assert_eq!(scan(&file).expect("a file").notes, BTreeMap::from([(1, 1), (2, 1), (3, 1)]));
        let good = by_hand(&[(0xb0, 22, 9)]);
        let mut not_riff = good.clone();
        not_riff[..4].copy_from_slice(b"RIFF");
        let mut other_chunk = good[..14].to_vec();
        other_chunk.extend_from_slice(b"MTrk\x00\x00\x00\x03\x00\xf0\x00");
        for bad in [not_riff, good[..good.len() - 3].to_vec(), other_chunk, good[..20].to_vec()] {
            assert!(matches!(scan(&bad), Err(Error::NotAFile(_))));
        }
    }

    #[test]
    fn a_file_is_its_events_in_time_order_with_releases_first() {
        let events = [
            note_on(0.010, LEFT, 60),
            control(0.010, LEFT, Field::Cutoff, Number(0.5)),
            control(0.006, 0, Field::Vol1, Number(9.0)),
            note_off(0.210, LEFT, 60),
            note_on(0.210, CENTER, 62),
            note_off(0.300, CENTER, 62),
        ];
        let data = smf_bytes(&events).expect("a file");
        // The header: format 1, four tracks, 500 ticks a quarter. Then the tempo track.
        assert_eq!(&data[..14], b"MThd\x00\x00\x00\x06\x00\x01\x00\x04\x01\xf4");
        assert_eq!(&data[14..33], b"MTrk\x00\x00\x00\x0b\x00\xff\x51\x03\x07\xa1\x20\x00\xff\x2f\x00");
        assert_eq!(
            messages_of(&data),
            vec![
                (6, 1, 0xb0, 22, Some(9)),
                (10, 1, 0xb0, 39, Some(64)),
                (10, 1, 0x90, 60, Some(100)),
                (210, 1, 0x80, 60, Some(0)),
                (210, 2, 0x90, 62, Some(100)),
                (300, 2, 0x80, 62, Some(0)),
            ]
        );
        // A gap of 200 ms takes two bytes as a variable-length quantity: 0x81 0x48.
        assert!(data.windows(5).any(|bytes| bytes == [0x81, 0x48, 0x80, 60, 0]));
        assert_eq!(counts(&events), Counts { notes: 2, ccs: 2, seconds: 0.3, most_ccs_in_a_tick: 2 });
        assert_eq!(smf_bytes(&[note_on(-0.004, LEFT, 60)]), Err(Error::BeforeStart));
    }

    #[test]
    fn times_round_as_python_rounds_them() {
        assert_eq!(round_to(20.0 * TICK_S - 0.004, 3), 0.196);
        assert_eq!(round_to(0.29600000000000004, 3), 0.296);
        assert_eq!(round_to(0.0625, 3), 0.062);
        assert_eq!(round_to(2.5, 0), 2.0);
        assert_eq!(round_to(0.19649, 4), 0.1965);
    }
}
