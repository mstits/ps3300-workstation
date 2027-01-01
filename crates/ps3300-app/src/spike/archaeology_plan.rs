//! What the archaeology probe sends and how it scores what it hears. Pure: nothing here touches
//! MIDI or audio, so every list and rule is tested offline.
//!
//! The plan has four sections. Bytes sets each byte of the edit buffer the workstation does not
//! use, and the spare bits of the ones it does, to a few values under a held chord. CCs sends
//! every control change the implementation chart leaves out, on channels 1 to 3 and the Global
//! channel. Messages plays velocity, pitch bend, RPN 0 to 2, aftertouch and notes outside the
//! keyboard. Limits (run by the runner, not listed here) streams dumps and CCs as fast as the
//! synth takes them and plays every key at once.
//!
//! Every item is a list of 1.5 s steps between two baseline steps. A step sends its change at
//! t = 0 over the held chord, reads the steady chord from 0.25 to 0.75 s, releases at 0.75 s
//! and strikes again at 1.0 s, so attack and release are read in every step.

use std::collections::BTreeMap;
use std::time::Duration;

use ps3300_core::cc::{self, mixer, panel};
use ps3300_core::codec::{OctaveFootage, SgWaveform};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::safety::SafetyLimiter;
use ps3300_core::semantic::{PanelParams, SemanticPatch};
use ps3300_midi::engine::probe_message_refusal;
use ps3300_midi::sysex::{self, ByteClass, MappedPart, PROGRAM_BYTES, ProgramImage};
use ps3300_midi::{WireLayout, messages};
use serde::Serialize;
use serde_json::{Value, json};

/// The four parts of the probe, run in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Bytes,
    Ccs,
    Messages,
    Limits,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Bytes, Section::Ccs, Section::Messages, Section::Limits];

    pub fn label(self) -> &'static str {
        match self {
            Section::Bytes => "bytes",
            Section::Ccs => "cc",
            Section::Messages => "messages",
            Section::Limits => "limits",
        }
    }
}

/// One step, measured from the moment its change is sent.
pub const STEP: Duration = Duration::from_millis(1500);
/// The steady window of a step, seconds from the send.
pub const STEADY_S: (f32, f32) = (0.25, 0.75);
/// When the chord is released and struck again inside a step, seconds from the send.
pub const RELEASE_AT_S: f32 = 0.75;
pub const STRIKE_AT_S: f32 = 1.0;
/// Time an edit-buffer read (11h and its 41h answer) is planned to take. An estimate, not
/// measured: the run records each read's real time.
pub const READ_BACK_ESTIMATE: Duration = Duration::from_millis(300);
/// Time a dump is given to load before the next step, as the other spikes give it.
pub const LOAD_SETTLE: Duration = Duration::from_millis(300);

// The base sound, all three panels on. ATTACK and RELEASE sit where the measured envelope
// tables (reference/measured-response.md, Envelope) put a 10 to 90% rise between 35 ms (0.4)
// and 250 ms (0.6) and a release to -40 dB of about 150 ms (0.5); the preflight checks the
// real times.
pub const BASE_CUTOFF: f32 = 0.6;
pub const BASE_ATTACK: f32 = 0.45;
pub const BASE_RELEASE: f32 = 0.5;
/// Mixer volume on every channel, under the speaker saver's clamp.
pub const BASE_MIXER: f32 = 0.6;
/// The preflight's allowed range for the base sound's attack (t90) and release (t20), ms.
pub const PREFLIGHT_MS: (f32, f32) = (30.0, 200.0);
/// The chord's keys come from this range. Widening it to 48 to 84 put two panels 29 Hz apart
/// at 494 and 523 Hz, whose beat rippled the mix's envelope and moved the attack reading
/// (1.7 of threshold offline with no change), so the range stays and crowded harmonics are left
/// out of the shape instead ([`SHAPE_CLEAR_HZ`]).
pub const CHORD_KEYS: (u8, u8) = (55, 72);
/// Harmonics the chord choice keeps apart, and how far apart, as a ratio.
pub const CHORD_HARMONICS: u32 = 10;
pub const CHORD_MIN_RATIO: f32 = 0.01;
/// The least distance in Hz between any two of those harmonics on different panels, at the
/// base's 8': the full main lobe of a Hann window over the steady span (4 / 0.5 s). Closer than
/// that, one panel's peak sits on the other's skirt, as LEFT and CENTER did 5.8 Hz apart on
/// 2026-12-12 (keys 55 and 56).
pub const CHORD_MIN_GAP_HZ: f32 = 4.0 / (STEADY_S.1 - STEADY_S.0);
/// A panel's harmonic is read into its shape only when no other panel's harmonic (of the first
/// [`CHORD_HARMONICS`]) lies within this many Hz: two main lobes, so the neighbour's leakage is
/// down in the sidelobes. At 12.6 Hz a weak harmonic beside a strong one read a 1.04 dB shape
/// change offline with nothing changed.
pub const SHAPE_CLEAR_HZ: f32 = 2.0 * CHORD_MIN_GAP_HZ;
/// How far under a panel's strongest harmonic its other harmonics are read, dB; lower reads
/// as this.
pub const SHAPE_RANGE_DB: f32 = 40.0;

/// Which of a panel's first [`SHAPE_HARMONICS`] harmonics (1-based) stand clear of every other
/// sounding panel's first [`CHORD_HARMONICS`] by [`SHAPE_CLEAR_HZ`].
pub fn clear_harmonics(hz: &[Option<f32>; 3], panel: usize) -> Vec<usize> {
    let Some(f0) = hz[panel] else { return Vec::new() };
    let others: Vec<f32> = hz.iter().enumerate().filter(|(p, _)| *p != panel).filter_map(|(_, f)| *f).flat_map(|f| (1..=CHORD_HARMONICS).map(move |k| f * k as f32)).collect();
    (1..=SHAPE_HARMONICS).filter(|&k| others.iter().all(|o| (o - f0 * k as f32).abs() >= SHAPE_CLEAR_HZ)).collect()
}
/// Harmonics read per panel for its shape.
pub const SHAPE_HARMONICS: usize = 8;
/// Velocity of every chord note.
pub const CHORD_VELOCITY: u8 = 100;

/// The base sound: sawtooth at 8', CUTOFF 0.6, no PEAK, no resonators, no modulation, FINE,
/// COARSE and TEMPERAMENT at zero, sustain full, all three mixer channels on at 0.6. Everything
/// else is kept from `r1`.
pub fn base_patch(r1: &HardwarePatch) -> HardwarePatch {
    let mut sem = SemanticPatch::from_hardware(r1);
    for p in &mut sem.panels {
        p.sg_waveform = SgWaveform::Sawtooth;
        p.scale = OctaveFootage::Ft8;
        p.fine_cents = 0.0;
        p.coarse_semitones = 0.0;
        p.temperament_cents = [0.0; 12];
        p.sg_mod_on = false;
        p.cutoff_mod_on = false;
        p.amp_mod_on = false;
        p.reso_mg2_mod_on = false;
        p.reso_intensity = 0.0;
        p.peak = 0.0;
        p.cutoff = BASE_CUTOFF;
        p.expand = 0.0;
        p.kbd_filter_balance = 0.0;
        p.kbd_volume_balance = 0.0;
        p.em_attack = BASE_ATTACK;
        p.em_decay = 0.5;
        p.em_sustain = 1.0;
        p.em_release = BASE_RELEASE;
    }
    sem.mixer.ch1_on = true;
    sem.mixer.ch2_on = true;
    sem.mixer.ch3_on = true;
    sem.mixer.ch1_volume = BASE_MIXER;
    sem.mixer.ch2_volume = BASE_MIXER;
    sem.mixer.ch3_volume = BASE_MIXER;
    let mut hw = r1.clone();
    sem.write_into(&mut hw);
    hw
}

/// The base image: R1 as the synth sent it, with the base sound's fields changed and every
/// other byte (the unmapped ones above all) kept as read.
pub fn base_image(r1: &ProgramImage) -> ProgramImage {
    r1.with_patch(&base_patch(&r1.patch()))
}

/// The all-keys limit's image: the base with CENTER 1/3 and RIGHT 2/3 of a semitone up and the
/// three mixer volumes at 0.35.
pub fn all_keys_image(base: &ProgramImage) -> ProgramImage {
    let mut sem = SemanticPatch::from_hardware(&base.patch());
    sem.panels[1].coarse_semitones = 1.0 / 3.0;
    sem.panels[2].coarse_semitones = 2.0 / 3.0;
    sem.mixer.ch1_volume = 0.35;
    sem.mixer.ch2_volume = 0.35;
    sem.mixer.ch3_volume = 0.35;
    let mut hw = base.patch();
    sem.write_into(&mut hw);
    base.with_patch(&hw)
}

/// The dump-stream limit's second image: LEFT CUTOFF 16 ten-bit steps over the base's, and the
/// base's own 10-bit CUTOFF.
pub fn dump_alt_image(base: &ProgramImage) -> (ProgramImage, u16) {
    let x0 = base.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap_or(600);
    let mut alt = base.clone();
    alt.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, (x0 + 16).min(1023));
    (alt, x0)
}

/// Whether `held` is an edit buffer this probe can have left in the synth when a run built on
/// `r1` was killed: R1 itself, the base, the base with one byte changed (a byte step, or a CC
/// that moved a hidden byte), the base with LEFT CUTOFF moved (the CC flood), or a limit's image.
/// Anything else was put there by someone since, and a resume would overwrite it.
pub fn left_by_this_probe(r1: &ProgramImage, held: &ProgramImage) -> bool {
    let base = base_image(r1);
    if held == r1 || held == &base || held == &all_keys_image(&base) || held == &dump_alt_image(&base).0 {
        return true;
    }
    let diff = base.diff(held);
    let (mut moved, x0) = dump_alt_image(&base);
    moved.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, x0 ^ 0x3FF);
    let cutoff = base.diff(&moved);
    diff.len() <= 1 || diff.iter().all(|o| cutoff.contains(o))
}

/// The frequency `key` sounds at on a panel set as `p`: 4' at the MIDI note (measured), each
/// footage an octave from it, then COARSE, FINE and the key's TEMPERAMENT pot. Hz.
pub fn sounding_hz(key: u8, p: &PanelParams) -> f32 {
    let octave = match p.scale {
        OctaveFootage::Ft16 => -2.0,
        OctaveFootage::Ft8 => -1.0,
        OctaveFootage::Ft4 => 0.0,
        OctaveFootage::Ft2 => 1.0,
    };
    let cents = 1200.0 * octave + 100.0 * p.coarse_semitones + p.fine_cents + p.temperament_cents[usize::from(key % 12)];
    440.0 * 2f32.powf((f32::from(key) - 69.0) / 12.0 + cents / 1200.0)
}

/// The closest two harmonics of two keys come, as a ratio from 1, over harmonics 1 to
/// [`CHORD_HARMONICS`] of each, for panels tuned alike.
fn closest_harmonics(a: u8, b: u8) -> f32 {
    let r = 2f32.powf((f32::from(b) - f32::from(a)) / 12.0);
    let mut best = f32::INFINITY;
    for j in 1..=CHORD_HARMONICS {
        for k in 1..=CHORD_HARMONICS {
            best = best.min((j as f32 / (k as f32 * r) - 1.0).abs());
        }
    }
    best
}

/// The closest two harmonics of two keys come, in Hz, over harmonics 1 to [`CHORD_HARMONICS`]
/// of each, at the base's 8' with no tuning offsets.
fn closest_harmonics_hz(a: u8, b: u8) -> f32 {
    let p = PanelParams { scale: OctaveFootage::Ft8, ..PanelParams::default() };
    let (fa, fb) = (sounding_hz(a, &p), sounding_hz(b, &p));
    let mut best = f32::INFINITY;
    for j in 1..=CHORD_HARMONICS {
        for k in 1..=CHORD_HARMONICS {
            best = best.min((j as f32 * fa - k as f32 * fb).abs());
        }
    }
    best
}

/// One key per panel (LEFT, CENTER, RIGHT) from [`CHORD_KEYS`] such that no harmonic of one
/// panel among the first ten lands within 1% of a harmonic of another, nor within
/// [`CHORD_MIN_GAP_HZ`] of one, so one mono recording gives each panel's pitch and harmonics.
/// Of the triples that qualify, the one whose closest pair in Hz is farthest apart; `None` when
/// none does.
pub fn chord_keys() -> Option<[u8; 3]> {
    let (lo, hi) = CHORD_KEYS;
    let mut best: Option<([u8; 3], f32)> = None;
    for a in lo..=hi {
        for b in a + 1..=hi {
            for c in b + 1..=hi {
                let ratio = closest_harmonics(a, b).min(closest_harmonics(b, c)).min(closest_harmonics(a, c));
                let gap = closest_harmonics_hz(a, b).min(closest_harmonics_hz(b, c)).min(closest_harmonics_hz(a, c));
                if ratio >= CHORD_MIN_RATIO && gap >= CHORD_MIN_GAP_HZ && best.is_none_or(|(_, g)| gap > g) {
                    best = Some(([a, b, c], gap));
                }
            }
        }
    }
    best.map(|(k, _)| k)
}

/// What a step sends at its start.
#[derive(Debug, Clone)]
pub enum Send {
    Nothing,
    /// An edit-buffer dump (41h) of this image.
    Image(Box<ProgramImage>),
    /// Channel messages, through the probe path.
    Messages(Vec<Vec<u8>>),
}

/// What a step holds: the chord on its three channels, or these (channel, key) pairs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notes {
    Chord,
    Keys { keys: Vec<(u8, u8)>, velocity: u8 },
}

#[derive(Debug, Clone)]
pub struct Step {
    pub label: String,
    pub send: Send,
    pub notes: Notes,
    /// Read the edit buffer back after the step.
    pub read_back: bool,
}

impl Step {
    pub fn baseline() -> Self {
        Step { label: "baseline".into(), send: Send::Nothing, notes: Notes::Chord, read_back: false }
    }

    fn change(label: String, send: Send) -> Self {
        Step { label, send, notes: Notes::Chord, read_back: false }
    }
}

/// One thing probed: its steps, and what puts it back after the last.
#[derive(Debug, Clone)]
pub struct Item {
    /// Path of its JSON under `items/`, without the extension, such as `bytes/LEFT-024`.
    pub id: String,
    pub section: Section,
    pub about: Value,
    pub steps: Vec<Step>,
    pub put_back: Send,
    /// After the put-back, read the edit buffer and check it equals the base image.
    pub check_image: bool,
    /// Scored against the baselines. False for an item whose steps hold other notes than the
    /// chord in a way the baselines cannot control for (notes off the keyboard): it reports its
    /// own reading, takes no effect and is not measured again.
    pub scored: bool,
}

impl Item {
    /// How long the item is planned to take, its after-baseline included.
    pub fn estimate(&self) -> Duration {
        let reads = self.steps.iter().filter(|s| s.read_back).count() + usize::from(self.check_image);
        let settle = if matches!(self.put_back, Send::Image(_)) { LOAD_SETTLE } else { Duration::ZERO };
        STEP * (self.steps.len() as u32 + 1) + READ_BACK_ESTIMATE * reads as u32 + settle
    }

    /// Every channel message the item can send, its put-back included.
    #[cfg(test)]
    pub fn messages(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for send in self.steps.iter().map(|s| &s.send).chain(std::iter::once(&self.put_back)) {
            if let Send::Messages(m) = send {
                out.extend(m.iter().cloned());
            }
        }
        out
    }

    /// Every image the item can send, its put-back included.
    #[cfg(test)]
    pub fn images(&self) -> Vec<&ProgramImage> {
        self.steps.iter().map(|s| &s.send).chain(std::iter::once(&self.put_back)).filter_map(|s| if let Send::Image(i) = s { Some(&**i) } else { None }).collect()
    }
}

/// Byte tiers: unmapped bytes, the spare bits of 10-bit fields, switches and selectors out of
/// range, and the text fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Unmapped,
    SpareBits,
    OutOfRange,
    Text,
}

/// The values an unmapped byte is set to: 0, 1, 64, 127 and 255 (every byte is 8 bits after
/// packing), and one either side of a nonzero original; never the original itself.
pub fn unmapped_values(original: u8) -> Vec<u8> {
    let mut v = vec![0u8, 1, 64, 127, 255];
    if original != 0 {
        v.push(original.wrapping_sub(1));
        v.push(original.saturating_add(1));
    }
    let mut out: Vec<u8> = Vec::new();
    for x in v {
        if x != original && !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// Fields whose spare bits are left alone: what the speaker saver reads (PEAK and RESONANCE
/// INT on each panel) and the three mixer volumes. A spare bit there could raise the level in a
/// way the saver, which reads the 10-bit value, would not see.
fn spare_bits_excluded(target: CcTarget, cc: u8) -> bool {
    match target {
        CcTarget::Panel(_) => cc == panel::DLPF_PEAK || cc == panel::RESO_INT,
        CcTarget::Mixer => mixer::CH_VOLUME.contains(&cc),
    }
}

/// The two bytes after the "MXER" tag (2 and 1 on this synth), left alone. On 2026-12-12
/// (archaeology-1797107472454) offset 4 set to 0 made the synth read the rest of the image another
/// way: 31 knob bytes came back at 0 or 1023 and offset 4 itself came back as 2, so it reads as a
/// format version. Offset 5 is left alone with it as the likely second half; that is not tested.
pub const HEADER_BYTES: [usize; 2] = [4, 5];

/// Block name and offset inside it for an image offset.
pub fn block_of(offset: usize) -> (&'static str, usize) {
    if offset < 64 {
        return ("MIXER", offset);
    }
    let rel = offset - 64;
    (["RIGHT", "CENTER", "LEFT"][(rel / 192).min(2)], rel % 192)
}

/// The tier and values for the byte at `offset` of `base`, or `None` for a byte the probe does
/// not touch (markers, the header's version bytes [`HEADER_BYTES`], and the low byte of a
/// 10-bit value, which is an ordinary value).
pub fn byte_probe(base: &ProgramImage, offset: usize) -> Option<(Tier, Vec<u8>)> {
    if HEADER_BYTES.contains(&offset) {
        return None;
    }
    let original = *base.as_bytes().get(offset)?;
    let without = |v: Vec<u8>| -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        for x in v {
            if x != original && !out.contains(&x) {
                out.push(x);
            }
        }
        out
    };
    match sysex::byte_class(offset)? {
        ByteClass::Marker => None,
        ByteClass::Unmapped => Some((Tier::Unmapped, unmapped_values(original))),
        ByteClass::Text => Some((Tier::Text, without(vec![0x00, 0x7F, 0xFF]))),
        ByteClass::Mapped { target, cc, part } => match part {
            MappedPart::TenBitLow => None,
            MappedPart::TenBitHigh if spare_bits_excluded(target, cc) => None,
            MappedPart::TenBitHigh => {
                let low = original & 0x03;
                Some((Tier::SpareBits, without(vec![low | 0x04, low | 0x80, low | 0xFC])))
            }
            MappedPart::Switch => Some((Tier::OutOfRange, without(vec![2, 0x7F, 0xFF]))),
            MappedPart::Selector(n) => Some((Tier::OutOfRange, without(vec![n, 0x7F, 0xFF]))),
        },
    }
}

/// One item per byte the probe touches, in tier order (unmapped, spare bits, out of range,
/// text) and by offset inside each tier. Each value is its own step: the base image with that
/// one byte changed, read back after. The base goes back at the end and is read back.
pub fn byte_items(base: &ProgramImage) -> Vec<Item> {
    let mut items = Vec::new();
    for tier in [Tier::Unmapped, Tier::SpareBits, Tier::OutOfRange, Tier::Text] {
        for offset in 0..PROGRAM_BYTES {
            let Some((t, values)) = byte_probe(base, offset) else { continue };
            if t != tier || values.is_empty() {
                continue;
            }
            let (block, at) = block_of(offset);
            let steps = values
                .iter()
                .filter_map(|&v| base.with_byte(offset, v).map(|img| Step { read_back: true, ..Step::change(format!("0x{v:02X}"), Send::Image(Box::new(img))) }))
                .collect();
            let class = format!("{:?}", sysex::byte_class(offset));
            items.push(Item {
                id: format!("bytes/{block}-{at:03}"),
                section: Section::Bytes,
                about: json!({
                    "offset": offset, "block": block, "offset_in_block": at, "tier": tier,
                    "class": class, "original": base.as_bytes()[offset], "values": values,
                }),
                steps,
                put_back: Send::Image(Box::new(base.clone())),
                check_image: true,
                scored: true,
            });
        }
    }
    items
}

/// The value a swept controller is put back to: 100 for volume (7) and expression (11), the GM
/// power-on volume, where RP-015 says 127 (the loudest value, and the step that trips the level
/// guard would put itself back); 64 for balance (8) and pan (10), 127 (null) for the NRPN and
/// RPN selects (98 to 101), 0 otherwise. The synth's own value for these cannot be read.
pub fn reset_value(cc: u8) -> u8 {
    match cc {
        7 | 11 => 100,
        8 | 10 => 64,
        98..=101 => 127,
        _ => 0,
    }
}

/// RPN null and NRPN null on `ch`: data entry after these changes nothing.
pub fn parameter_null(ch: u8) -> Vec<Vec<u8>> {
    [(101, 127), (100, 127), (99, 127), (98, 127)].iter().map(|&(n, v)| messages::control_change(ch, n, v).to_vec()).collect()
}

/// The channels the CC sweep covers: 1 to 3, then the Global channel when it is not one of
/// them. Zero-based.
pub fn cc_channels(layout: &WireLayout) -> Vec<u8> {
    let g = layout.global_channel & 0x0F;
    let mut ch: Vec<u8> = cc::PANEL_CHANNELS.to_vec();
    if !ch.contains(&g) {
        ch.push(g);
    }
    ch
}

/// The CCs the plain sweep sends on `ch`: 0 to 119 less what the synth implements there
/// (the panel CCs on channels 1 to 3, the mixer CCs on the Global channel), ascending, with the
/// data entry and parameter selects (96 to 101) moved to the end.
pub fn swept_ccs(layout: &WireLayout, ch: u8) -> Vec<u8> {
    let g = layout.global_channel & 0x0F;
    let implemented = |n: u8| (ch < 3 && panel::ALL.contains(&n)) || (ch == g && mixer::ALL.contains(&n));
    let (late, early): (Vec<u8>, Vec<u8>) = (0u8..=119).filter(|&n| !implemented(n)).partition(|n| (96..=101).contains(n));
    early.into_iter().chain(late).collect()
}

/// The channel mode block: CC 120 to 123 (all sound off, reset all controllers, local control,
/// all notes off). Omni off and on, mono and poly (124 to 127) are left out: they change how the
/// synth receives, a Poly On on the basic channel can take it out of multi-channel mode, the
/// mode it was in cannot be read back, and the R1 dump cannot undo it.
pub const MODE_CCS: std::ops::RangeInclusive<u8> = 120..=123;

/// What puts a channel mode message back: local control on after 122, nothing for 120, 121 and
/// 123 (the chord is struck again in every step anyway). Local control cannot be read, so on is
/// assumed (docs/development.md says so).
fn mode_put_back(ch: u8, n: u8) -> Vec<Vec<u8>> {
    if n == 122 { vec![messages::control_change(ch, 122, 127).to_vec()] } else { Vec::new() }
}

/// The CC section: per channel, every swept CC at 0, 64 and 127, put back to its reset value
/// (with RPN and NRPN null after a select or data entry); then the mode block on the three
/// panel channels only, never on the Global channel.
pub fn cc_items(layout: &WireLayout) -> Vec<Item> {
    let mut items = Vec::new();
    for ch in cc_channels(layout) {
        for n in swept_ccs(layout, ch) {
            let mut back = vec![messages::control_change(ch, n, reset_value(n)).to_vec()];
            if matches!(n, 6 | 38 | 96..=101) {
                back.extend(parameter_null(ch));
            }
            items.push(cc_item(ch, n, back, "plain"));
        }
    }
    for ch in cc::PANEL_CHANNELS {
        for n in MODE_CCS {
            items.push(cc_item(ch, n, mode_put_back(ch, n), "mode"));
        }
    }
    items
}

fn cc_item(ch: u8, n: u8, put_back: Vec<Vec<u8>>, block: &str) -> Item {
    Item {
        id: format!("cc/ch{}-cc{n:03}", ch + 1),
        section: Section::Ccs,
        about: json!({ "channel": ch + 1, "cc": n, "block": block, "reset_to": reset_value(n) }),
        steps: [0u8, 64, 127].iter().map(|&v| Step::change(format!("{v}"), Send::Messages(vec![messages::control_change(ch, n, v).to_vec()]))).collect(),
        put_back: if put_back.is_empty() { Send::Nothing } else { Send::Messages(put_back) },
        check_image: false,
        scored: true,
    }
}

/// The setup the CC section sends first: RPN and NRPN null on every swept channel, so a lone
/// data entry acts on nothing.
pub fn cc_setup(layout: &WireLayout) -> Vec<Vec<u8>> {
    cc_channels(layout).into_iter().flat_map(parameter_null).collect()
}

fn bend(ch: u8, value: u16) -> Vec<u8> {
    let v = value.min(16383);
    vec![0xE0 | (ch & 0x0F), (v & 0x7F) as u8, (v >> 7) as u8]
}

/// Select RPN `n` on `ch` and set it to `msb`, `lsb`.
fn rpn(ch: u8, n: u8, msb: u8, lsb: u8) -> Vec<Vec<u8>> {
    [(101, 0), (100, n), (6, msb), (38, lsb)].iter().map(|&(c, v)| messages::control_change(ch, c, v).to_vec()).collect()
}

/// Pitch bend values the bend items step through: the extremes and 512 either side of centre.
pub const BEND_VALUES: [u16; 4] = [0, 7680, 8704, 16383];
/// Pitch bend centre.
pub const BEND_CENTRE: u16 = 8192;

/// The message section's first part: velocity, pitch bend per channel, aftertouch and notes
/// outside the keyboard. The RPN items need the bend range these measure and come after
/// ([`rpn_items`]).
pub fn message_items(layout: &WireLayout, chord: [u8; 3]) -> Vec<Item> {
    let panels: Vec<u8> = cc::PANEL_CHANNELS.to_vec();
    let mut items = Vec::new();
    let mut velocity_steps = Vec::new();
    for _ in 0..2 {
        for v in [1u8, 64, 127] {
            velocity_steps.push(Step {
                label: format!("velocity {v}"),
                send: Send::Nothing,
                notes: Notes::Keys { keys: panels.iter().map(|&ch| (ch, chord[usize::from(ch)])).collect(), velocity: v },
                read_back: false,
            });
        }
    }
    items.push(Item {
        id: "messages/velocity".into(),
        section: Section::Messages,
        about: json!({ "what": "the chord's keys struck at velocity 1, 64 and 127, twice" }),
        steps: velocity_steps,
        put_back: Send::Nothing,
        check_image: false,
        scored: true,
    });
    for ch in cc_channels(layout) {
        items.push(Item {
            id: format!("messages/pitch-bend-ch{}", ch + 1),
            section: Section::Messages,
            about: json!({ "channel": ch + 1, "values": BEND_VALUES, "put_back": BEND_CENTRE }),
            steps: BEND_VALUES.iter().map(|&v| Step::change(format!("bend {v}"), Send::Messages(vec![bend(ch, v)]))).collect(),
            put_back: Send::Messages(vec![bend(ch, BEND_CENTRE)]),
            check_image: false,
            scored: true,
        });
    }
    let at_channels = cc_channels(layout);
    items.push(Item {
        id: "messages/aftertouch-channel".into(),
        section: Section::Messages,
        about: json!({ "channels": at_channels.iter().map(|c| c + 1).collect::<Vec<_>>(), "values": [0, 64, 127, 0] }),
        steps: [0u8, 64, 127, 0]
            .iter()
            .map(|&v| Step::change(format!("pressure {v}"), Send::Messages(at_channels.iter().map(|&ch| vec![0xD0 | ch, v]).collect())))
            .collect(),
        put_back: Send::Messages(at_channels.iter().map(|&ch| vec![0xD0 | ch, 0]).collect()),
        check_image: false,
        scored: true,
    });
    let poly = |v: u8| -> Vec<Vec<u8>> { panels.iter().map(|&ch| vec![0xA0 | ch, chord[usize::from(ch)], v]).collect() };
    items.push(Item {
        id: "messages/aftertouch-poly".into(),
        section: Section::Messages,
        about: json!({ "keys": chord, "values": [0, 64, 127, 0] }),
        steps: [0u8, 64, 127, 0].iter().map(|&v| Step::change(format!("poly pressure {v}"), Send::Messages(poly(v)))).collect(),
        put_back: Send::Messages(poly(0)),
        check_image: false,
        scored: true,
    });
    let lone = |k: u8, label: String| Step {
        label,
        send: Send::Nothing,
        notes: Notes::Keys { keys: vec![(cc::PANEL_CHANNELS[0], k)], velocity: CHORD_VELOCITY },
        read_back: false,
    };
    items.push(Item {
        id: "messages/notes-out-of-range".into(),
        section: Section::Messages,
        about: json!({
            "keys": OUT_OF_RANGE_KEYS, "controls": OUT_OF_RANGE_CONTROLS, "keyboard": [cc::NOTE_MIN, cc::NOTE_MAX],
            "reading": "each key alone on LEFT, after an in-range control at the same end. A low key sounds as itself when there is energy at its own fundamental, which a fold up an octave cannot make; a high key folds when there is energy at the folded key's fundamental, which the true key cannot make. Not scored against the chord baselines.",
        }),
        steps: OUT_OF_RANGE_STEPS.iter().map(|&k| lone(k, if OUT_OF_RANGE_CONTROLS.contains(&k) { format!("control {k}") } else { format!("key {k}") })).collect(),
        put_back: Send::Nothing,
        check_image: false,
        scored: false,
    });
    items
}

/// Keys outside the 49-key keyboard (48 to 96) the probe plays.
pub const OUT_OF_RANGE_KEYS: [u8; 4] = [36, 47, 97, 108];
/// The in-range keys at each end of the keyboard, played the same way as the controls.
pub const OUT_OF_RANGE_CONTROLS: [u8; 2] = [cc::NOTE_MIN, cc::NOTE_MAX];
/// The order the out-of-range item plays: each end's control, then its keys.
const OUT_OF_RANGE_STEPS: [u8; 6] = [cc::NOTE_MIN, 36, 47, cc::NOTE_MAX, 97, 108];

/// The out-of-range reading from levels per step as (key, level at its own fundamental, level at
/// the folded key's fundamental), dBFS. A low key (under the keyboard) sounds as itself when the
/// level at its own fundamental is within [`FOLD_TEST_DB`] of the low control's level at its
/// own; a high key folds when the level at the folded key's fundamental is within the same of
/// the high control's level at its own. The other test at each end cannot separate the two
/// (a fold of 36 up to 48 sounds at 36's second harmonic), so it is not made.
pub fn fold_reading(levels: &[(u8, Option<f32>, Option<f32>)]) -> Value {
    let control = |k: u8| levels.iter().find(|l| l.0 == k).and_then(|l| l.1);
    let (low, high) = (control(cc::NOTE_MIN), control(cc::NOTE_MAX));
    let rows: Vec<Value> = levels
        .iter()
        .filter(|l| !(cc::NOTE_MIN..=cc::NOTE_MAX).contains(&l.0))
        .map(|&(k, at_key, at_folded)| {
            let (test, level, against) = if k < cc::NOTE_MIN { ("sounds_as_itself", at_key, low) } else { ("folds", at_folded, high) };
            let answer = match (level, against) {
                (Some(l), Some(c)) => Value::Bool(l >= c - FOLD_TEST_DB),
                _ => Value::Null,
            };
            json!({ "key": k, "folded_key": folded_key(k), "test": test, "answer": answer, "level_db": level, "control_db": against })
        })
        .collect();
    json!({ "control_db": { "low": low, "high": high }, "keys": rows, "within_db": FOLD_TEST_DB })
}

/// How close to the control's level a test level must be to count, dB.
pub const FOLD_TEST_DB: f32 = 12.0;

/// `key` folded into the keyboard by octaves.
pub fn folded_key(key: u8) -> u8 {
    let mut k = key;
    while k < cc::NOTE_MIN {
        k += 12;
    }
    while k > cc::NOTE_MAX {
        k -= 12;
    }
    k
}

/// The RPN items, on the three panel channels at once. RPN 0 sets a 12-semitone bend range
/// and bends to both extremes; it puts back `range_semitones`, the range the bend items read
/// ([`bend_range_semitones`]; with no reading the RPN items are not run), checks it with one more bend to the
/// top, and ends with RPN null. RPN 1 (fine tuning) and RPN 2 (coarse tuning) step through two
/// values each and go back to their centre (64, 0 and 64).
pub fn rpn_items(range_semitones: u8) -> Vec<Item> {
    let chs: Vec<u8> = cc::PANEL_CHANNELS.to_vec();
    let all = |f: &dyn Fn(u8) -> Vec<Vec<u8>>| -> Vec<Vec<u8>> { chs.iter().flat_map(|&c| f(c)).collect() };
    let null = all(&|c| parameter_null(c));
    let mut rpn0 = vec![
        Step::change("range 12, bend top".into(), Send::Messages([all(&|c| rpn(c, 0, 12, 0)), all(&|c| vec![bend(c, 16383)])].concat())),
        Step::change("range 12, bend bottom".into(), Send::Messages(all(&|c| vec![bend(c, 0)]))),
    ];
    rpn0.push(Step::change(
        format!("range {range_semitones} put back, bend top"),
        Send::Messages([all(&|c| rpn(c, 0, range_semitones, 0)), null.clone(), all(&|c| vec![bend(c, 16383)])].concat()),
    ));
    let mut items = vec![Item {
        id: "messages/rpn0-bend-range".into(),
        section: Section::Messages,
        about: json!({ "put_back_range_semitones": range_semitones, "reading": "the last step bends to the top with the range put back; it should match the bend items' 16383 step" }),
        steps: rpn0,
        put_back: Send::Messages([all(&|c| vec![bend(c, BEND_CENTRE)]), null.clone()].concat()),
        check_image: false,
        scored: true,
    }];
    for (n, name, values, centre) in [(1u8, "rpn1-fine-tune", [(0u8, 0u8), (127, 127)], (64u8, 0u8)), (2, "rpn2-coarse-tune", [(52, 0), (76, 0)], (64, 0))] {
        items.push(Item {
            id: format!("messages/{name}"),
            section: Section::Messages,
            about: json!({ "rpn": n, "values_msb_lsb": values, "put_back": centre }),
            steps: values.iter().map(|&(m, l)| Step::change(format!("rpn {n} = {m}/{l}"), Send::Messages(all(&|c| rpn(c, n, m, l))))).collect(),
            put_back: Send::Messages([all(&|c| rpn(c, n, centre.0, centre.1)), null.clone()].concat()),
            check_image: false,
            scored: true,
        });
    }
    items
}

/// The bend range in whole semitones from a bend item's written JSON, read on LEFT from the
/// steps 512 either side of centre (8704 and 7680). Those move the pitch by a sixteenth of the
/// range, 12.5 cents at 2 semitones, inside the chord pitch search; the extremes move it by the
/// whole range and leave the search window at any range over about 0.45 semitone, so they are
/// not used. Each step's LEFT pitch is taken against the mean of the two baselines, whether it
/// counted as a change or not. `None` when neither step read LEFT's pitch, when the two disagree
/// by more than half a semitone of range, when the range is not within a quarter of a whole
/// semitone, or when it rounds to 0: RPN 0 is then left alone. A bend that moved nothing says
/// the synth did not answer it (on 2026-12-12 the bend items read no change on the synth), not
/// that its range is 0, and putting back 0 would overwrite a range never read.
pub fn bend_range_semitones(doc: &Value) -> Option<u8> {
    let key = "L.pitch_c";
    let base = 0.5 * (doc["before_baseline"][key].as_f64()? + doc["after_baseline"][key].as_f64()?);
    let steps = doc["steps"].as_array()?;
    let mut ranges = Vec::new();
    for (value, sign) in [(BEND_CENTRE + 512, 1.0), (BEND_CENTRE - 512, -1.0)] {
        let label = format!("bend {value}");
        let Some(step) = steps.iter().find(|s| s["label"] == label.as_str()) else { continue };
        if let Some(p) = step["metrics"][key].as_f64() {
            ranges.push(sign * (p - base) * 16.0 / 100.0);
        }
    }
    let (lo, hi) = ranges.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &r| (a.min(r), b.max(r)));
    if ranges.is_empty() || hi - lo > 0.5 {
        return None;
    }
    let r = ranges.iter().sum::<f64>() / ranges.len() as f64;
    ((r - r.round()).abs() <= 0.25 && (1.0..=24.0).contains(&r.round())).then(|| r.round() as u8)
}

/// What every stop sends before R1, on top of PANIC: the channel state a stopped item can leave
/// that the 640-byte image does not hold. On channels 1 to 3 and the Global channel: sustain,
/// sostenuto and hold 2 off (64, 66, 69), pitch bend centred, channel pressure 0, modulation 0;
/// volume and expression to 100 ([`reset_value`]). When the RPN items have run: RPN 0 to
/// `bend_range` and RPN 1 and 2 to their centre on the panel channels. RPN and NRPN null last.
/// A CC the synth implements on that channel (a panel or mixer field) is skipped: the image
/// holds it and R1 puts it back. Reset All Controllers (121) is not sent: what it does on this
/// synth is one of the things probed.
pub fn channel_reset(layout: &WireLayout, rpn_put_back: Option<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for ch in cc_channels(layout) {
        let swept = swept_ccs(layout, ch);
        for n in [64u8, 66, 69, 1, 7, 11].into_iter().filter(|n| swept.contains(n)) {
            out.push(messages::control_change(ch, n, reset_value(n)).to_vec());
        }
        out.push(bend(ch, BEND_CENTRE));
        out.push(vec![0xD0 | ch, 0]);
    }
    if let Some(range) = rpn_put_back {
        for ch in cc::PANEL_CHANNELS {
            out.extend(rpn(ch, 0, range, 0));
            out.extend(rpn(ch, 1, 64, 0));
            out.extend(rpn(ch, 2, 64, 0));
        }
    }
    for ch in cc_channels(layout) {
        out.extend(parameter_null(ch));
    }
    out
}

/// Why the speaker saver would refuse this image: it decodes the image's fields and clamps a
/// panel with PEAK and RESONANCE INT both over 0.75. Any clamp refuses the send.
pub fn saver_refusal(image: &ProgramImage) -> Option<String> {
    let mut p = image.patch();
    let w = SafetyLimiter { speaker_saver: true }.enforce(&mut p);
    (!w.is_empty()).then(|| w.join("; "))
}

/// Why the speaker saver would refuse this message on top of `patch`: a control change to an
/// implemented field (in multi-channel form) is applied and the patch checked; any clamp
/// refuses. Other messages pass.
pub fn message_saver_refusal(patch: &HardwarePatch, layout: &WireLayout, m: &[u8]) -> Option<String> {
    let &[status, n, v] = m else { return None };
    if status & 0xF0 != 0xB0 {
        return None;
    }
    let ch = status & 0x0F;
    let target = if ch == layout.global_channel & 0x0F && mixer::ALL.contains(&n) {
        CcTarget::Mixer
    } else if ch < 3 && panel::ALL.contains(&n) {
        CcTarget::Panel(ch)
    } else {
        return None;
    };
    let mut p = patch.clone();
    p.set(target, n, v);
    let w = SafetyLimiter { speaker_saver: true }.enforce(&mut p);
    (!w.is_empty()).then(|| w.join("; "))
}

/// Why a message may not go out from the probe, if it may not: the engine's probe-path rule,
/// then the speaker saver.
pub fn message_refusal(patch: &HardwarePatch, layout: &WireLayout, m: &[u8]) -> Option<String> {
    probe_message_refusal(m).or_else(|| message_saver_refusal(patch, layout, m))
}

// ---- scoring ----

/// Named readings of one step: per panel (prefix L, C or R) pitch, level, pitch steadiness and
/// harmonics 1 to 8; for the whole take centroid, level, attack, release and the level and
/// centroid tracks.
pub type Metrics = BTreeMap<String, f32>;

/// Panel prefixes in metric names.
pub const PANEL_PREFIX: [&str; 3] = ["L", "C", "R"];

/// A harmonic level, read as part of a panel's shape rather than scored alone.
fn is_harmonic(name: &str) -> bool {
    name.split_once('.').is_some_and(|(_, m)| m.starts_with('h') && m.ends_with("_db"))
}

/// 1% of a frequency, in cents.
pub fn one_percent_cents() -> f32 {
    1200.0 * 1.01f32.log2()
}

/// The smallest change of a metric that counts, whatever the noise: pitch 1.5 cents, centroid
/// 1%, level 0.5 dB, harmonic shape 1 dB RMS, attack and release 10% of the baseline and at
/// least 5 ms, a steadiness reading (a standard deviation) three times its baseline.
pub fn floor_for(name: &str, baseline: f32) -> f32 {
    let m = name.rsplit_once('.').map_or(name, |(_, m)| m);
    match m {
        "pitch_c" => 1.5,
        "centroid_c" => one_percent_cents(),
        "level_db" => 0.5,
        "shape_db" => 1.0,
        // Both ends of an envelope time fall on 5 ms frames, so two frames is the reading's
        // own resolution.
        "attack_ms" | "release_ms" => (0.1 * baseline.abs()).max(2000.0 * super::analysis::ENVELOPE_FRAME_S),
        // A standard deviation from a few pieces (pitch_std_c takes four) spreads by about 40%
        // with a heavy upper tail, so the step must reach three times the baseline (a ratio
        // test, |delta| >= 2 x baseline), and a drop to zero scores 0.5, not a change.
        _ if is_std(m) => (2.0 * baseline.abs()).max(0.01),
        _ => f32::INFINITY,
    }
}

/// A steadiness reading: the standard deviation of a level, centroid or pitch track.
fn is_std(metric: &str) -> bool {
    metric.ends_with("_std_db") || metric.ends_with("_std_c")
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    v.retain(|x| x.is_finite());
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let m = v.len() / 2;
    Some(if v.len().is_multiple_of(2) { 0.5 * (v[m - 1] + v[m]) } else { v[m] })
}

/// Harmonic levels of one panel relative to their own mean, dB, over the harmonics the reading
/// holds (those clear of the other panels, [`clear_harmonics`]); `None` under two.
fn shape(m: &Metrics, prefix: &str) -> Option<Vec<f32>> {
    let h: Vec<f32> = (1..=SHAPE_HARMONICS).filter_map(|k| m.get(&format!("{prefix}.h{k}_db")).copied()).collect();
    if h.len() < 2 {
        return None;
    }
    let mean = h.iter().sum::<f32>() / h.len() as f32;
    Some(h.iter().map(|x| x - mean).collect())
}

/// RMS difference between two shapes, dB.
fn shape_distance(a: &[f32], b: &[f32]) -> f32 {
    (a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / a.len().max(1) as f32).sqrt()
}

/// Noise per metric from a batch's baseline steps: 1.4826 x the median absolute deviation of
/// the differences between consecutive baselines, over the square root of 2 (a difference of
/// two readings carries the noise of both). Shape noise is the median distance between
/// consecutive baselines' shapes over the square root of 2.
pub fn batch_sigma(baselines: &[Metrics]) -> Metrics {
    let mut out = Metrics::new();
    let names: std::collections::BTreeSet<&String> = baselines.iter().flat_map(|m| m.keys()).filter(|n| !is_harmonic(n)).collect();
    for name in names {
        let diffs: Vec<f32> = baselines.windows(2).filter_map(|w| Some(w[1].get(name)? - w[0].get(name)?)).collect();
        let Some(med) = median(diffs.clone()) else { continue };
        let Some(mad) = median(diffs.iter().map(|d| (d - med).abs()).collect()) else { continue };
        out.insert(name.clone(), 1.4826 * mad / std::f32::consts::SQRT_2);
    }
    for p in PANEL_PREFIX {
        let d: Vec<f32> = baselines.windows(2).filter_map(|w| Some(shape_distance(&shape(&w[0], p)?, &shape(&w[1], p)?))).collect();
        if let Some(m) = median(d) {
            out.insert(format!("{p}.shape_db"), m / std::f32::consts::SQRT_2);
        }
    }
    out
}

/// One metric's change in one step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricChange {
    pub name: String,
    /// Step minus the mean of the two baselines; `None` when the step had no reading.
    pub delta: Option<f32>,
    /// max(5 sigma, floor).
    pub threshold: f32,
    /// |delta| / threshold, or [`LOST_EFFECT`] when the baselines read it and the step did not.
    pub effect: f32,
}

/// Effect given to a metric both baselines read and the step lost (a panel fell silent, or its
/// pitch left the search window).
pub const LOST_EFFECT: f32 = 99.0;

/// What one step did, against the baselines either side of its item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Verdict {
    /// The largest metric effect; 1 or more is a change.
    pub effect: f32,
    pub top_metric: Option<String>,
    /// The top metric's delta sign: +1, -1 or 0.
    pub sign: i8,
    /// Changes at or over threshold, largest first.
    pub changes: Vec<MetricChange>,
}

/// Score a step: per metric the change from the mean of the two baselines against
/// max(5 sigma, floor). Shape is the RMS of the harmonic level changes after each set's own
/// mean is taken out, so a level change alone does not count as one.
pub fn effect_verdict(before: &Metrics, after: &Metrics, step: &Metrics, sigma: &Metrics) -> Verdict {
    let mut all = Vec::new();
    for (name, b) in before.iter().filter(|(n, _)| !is_harmonic(n)) {
        let Some(a) = after.get(name) else { continue };
        let base = 0.5 * (a + b);
        let threshold = (5.0 * sigma.get(name).copied().unwrap_or(0.0)).max(floor_for(name, base));
        let (delta, effect) = match step.get(name) {
            Some(s) => (Some(s - base), (s - base).abs() / threshold),
            None => (None, LOST_EFFECT),
        };
        all.push(MetricChange { name: name.clone(), delta, threshold, effect });
    }
    for p in PANEL_PREFIX {
        let (Some(b), Some(a)) = (shape(before, p), shape(after, p)) else { continue };
        let name = format!("{p}.shape_db");
        let mean: Vec<f32> = a.iter().zip(&b).map(|(x, y)| 0.5 * (x + y)).collect();
        let threshold = (5.0 * sigma.get(&name).copied().unwrap_or(0.0)).max(floor_for(&name, 0.0));
        let (delta, effect) = match shape(step, p) {
            Some(s) => {
                let d = shape_distance(&s, &mean);
                (Some(d), d / threshold)
            }
            None => (None, LOST_EFFECT),
        };
        all.push(MetricChange { name, delta, threshold, effect });
    }
    all.sort_by(|x, y| y.effect.total_cmp(&x.effect));
    let top = all.first();
    Verdict {
        effect: top.map_or(0.0, |c| c.effect),
        top_metric: top.map(|c| c.name.clone()),
        sign: top.and_then(|c| c.delta).map_or(0, |d| if d > 0.0 { 1 } else if d < 0.0 { -1 } else { 0 }),
        changes: all.into_iter().filter(|c| c.effect >= 1.0).collect(),
    }
}

/// Whether the baselines either side of an item disagree by more than max(3 sigma, floor) on
/// any metric: the synth drifted or something else moved during the item, and it is run again.
/// Steadiness readings are left out: two of them disagree by chance too often to call drift.
pub fn unsteady(before: &Metrics, after: &Metrics, sigma: &Metrics) -> Option<String> {
    for (name, b) in before.iter().filter(|(n, _)| !is_harmonic(n) && !is_std(n)) {
        let Some(a) = after.get(name) else { return Some(format!("{name} read before the item and not after")) };
        let limit = (3.0 * sigma.get(name).copied().unwrap_or(0.0)).max(floor_for(name, 0.5 * (a + b)));
        if (a - b).abs() > limit {
            return Some(format!("{name} moved {:.2} between the baselines (limit {limit:.2})", a - b));
        }
    }
    None
}

/// A second measurement confirms the first when the same metric passes again with the same sign.
pub fn confirms(first: &Verdict, again: &Verdict) -> bool {
    let Some(top) = &first.top_metric else { return false };
    again.changes.iter().any(|c| &c.name == top && c.delta.is_none_or(|d| (d > 0.0) == (first.sign > 0) || first.sign == 0))
}

/// Every message the items can send, for the plan walk.
#[cfg(test)]
pub fn all_messages(items: &[Item]) -> Vec<Vec<u8>> {
    items.iter().flat_map(Item::messages).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::fake_synth::filled_image;

    fn base() -> ProgramImage {
        base_image(&filled_image(21, "Init Program"))
    }

    /// The byte items cover every unmapped offset of the image exactly once but the header's
    /// version bytes, every byte item has values, and no offset appears in two tiers. Seen
    /// failing with the mixer's bytes 62 and 63 skipped by `byte_probe` ("241 unmapped items
    /// against 243 unmapped bytes"), and with offsets 4 and 5 probed (the first full run on the
    /// synth stopped on offset 4).
    #[test]
    fn the_byte_items_cover_every_unmapped_offset_once() {
        let base = base();
        let items = byte_items(&base);
        let offset = |i: &Item| i.about["offset"].as_u64().unwrap() as usize;
        assert!(items.iter().all(|i| !HEADER_BYTES.contains(&offset(i))), "a header version byte is probed");
        let unmapped: Vec<usize> = (0..PROGRAM_BYTES).filter(|&o| sysex::byte_class(o) == Some(ByteClass::Unmapped) && !HEADER_BYTES.contains(&o)).collect();
        let probed: Vec<usize> = items.iter().filter(|i| i.about["tier"] == "unmapped").map(offset).collect();
        assert_eq!(probed.len(), unmapped.len(), "{} unmapped items against {} unmapped bytes", probed.len(), unmapped.len());
        assert_eq!(probed, unmapped, "in offset order, each once");
        let mut every: Vec<usize> = items.iter().map(offset).collect();
        let n = every.len();
        every.sort_unstable();
        every.dedup();
        assert_eq!(every.len(), n, "no offset in two items");
        assert!(items.iter().all(|i| !i.steps.is_empty()), "every item sends something");
        let ids: std::collections::BTreeSet<&String> = items.iter().map(|i| &i.id).collect();
        assert_eq!(ids.len(), n, "file names are unique");
        // Tier sizes: 243 unmapped less the 2 header bytes, 103 spare-bit bytes, 29 switches and
        // selectors, 128 text.
        let count = |t: &str| items.iter().filter(|i| i.about["tier"] == t).count();
        assert_eq!((count("unmapped"), count("spare_bits"), count("out_of_range"), count("text")), (241, 103, 29, 128));
    }

    /// Every image a byte item sends differs from the base in exactly the probed byte, never
    /// equals it, never touches a block marker, and passes the speaker saver; the put-back is
    /// the base itself. Seen failing with each image also setting the next byte
    /// ("bytes/RIGHT-004 value 0x01 differs at [68, 69]").
    #[test]
    fn every_byte_image_differs_from_the_base_in_the_probed_byte_alone() {
        let base = base();
        for item in byte_items(&base) {
            let at = item.about["offset"].as_u64().unwrap() as usize;
            let values: Vec<u8> = item.about["values"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect();
            assert_eq!(item.steps.len(), values.len(), "{}", item.id);
            for (step, v) in item.steps.iter().zip(values) {
                let Send::Image(img) = &step.send else { panic!("{} sends an image", item.id) };
                assert_eq!(img.diff(&base), vec![at], "{} value {v:#04x} differs at {:?}", item.id, img.diff(&base));
                assert_eq!(img.as_bytes()[at], v);
                assert!(saver_refusal(img).is_none(), "{}", item.id);
                assert!(sysex::edit_buffer_image(&sysex::current_dump_image(0, img)).is_ok(), "{} goes out as a 41h", item.id);
            }
            let Send::Image(back) = &item.put_back else { panic!("{} puts the base back", item.id) };
            assert_eq!(**back, base);
        }
    }

    /// The base keeps R1's unmapped bytes and names, and changes only the fields the base sound
    /// sets. Seen failing with `ProgramImage::from_patch` in place of `with_patch` ("offset 4":
    /// the blank image's 2 in place of R1's byte).
    #[test]
    fn the_base_image_keeps_r1s_own_bytes() {
        let r1 = filled_image(21, "Init Program");
        let b = base_image(&r1);
        for o in (0..PROGRAM_BYTES).filter(|&o| matches!(sysex::byte_class(o), Some(ByteClass::Unmapped | ByteClass::Text | ByteClass::Marker))) {
            assert_eq!(b.as_bytes()[o], r1.as_bytes()[o], "offset {o}");
        }
        let sem = SemanticPatch::from_hardware(&b.patch());
        for p in &sem.panels {
            assert_eq!((p.sg_waveform, p.scale), (SgWaveform::Sawtooth, OctaveFootage::Ft8));
            assert!(p.peak == 0.0 && p.reso_intensity == 0.0 && !p.sg_mod_on && !p.amp_mod_on && !p.cutoff_mod_on);
            assert!((p.cutoff - BASE_CUTOFF).abs() < 0.01 && (p.em_sustain - 1.0).abs() < 0.01);
        }
        assert!(sem.mixer.ch1_on && sem.mixer.ch2_on && sem.mixer.ch3_on);
        assert!(saver_refusal(&b).is_none());
    }

    /// The chord's three keys keep every pair of their first ten harmonics more than 1% apart
    /// and more than [`CHORD_MIN_GAP_HZ`] apart, and the checks catch a fifth and the chord the
    /// synth played on 2026-12-12. Seen failing with the ratio test inverted (`gap <
    /// CHORD_MIN_RATIO`): it chose 55 and 58, whose harmonics come 0.9% apart; and with the
    /// chord chosen by ratio alone: 55, 56 and 66, whose fundamentals are 5.8 Hz apart.
    #[test]
    fn the_chord_keeps_every_harmonic_apart() {
        let k = chord_keys().expect("a chord exists in the key range");
        assert!(k.iter().all(|&x| (CHORD_KEYS.0..=CHORD_KEYS.1).contains(&x)), "{k:?}");
        for (a, b) in [(k[0], k[1]), (k[1], k[2]), (k[0], k[2])] {
            assert!(closest_harmonics(a, b) >= CHORD_MIN_RATIO, "{a} {b}: {}", closest_harmonics(a, b));
        }
        for (a, b) in [(k[0], k[1]), (k[1], k[2]), (k[0], k[2])] {
            assert!(closest_harmonics_hz(a, b) >= CHORD_MIN_GAP_HZ, "{a} {b}: {} Hz", closest_harmonics_hz(a, b));
        }
        assert!(closest_harmonics_hz(55, 56) < CHORD_MIN_GAP_HZ, "the 2026-12-12 chord's LEFT and CENTER, 5.8 Hz apart");
        assert!(closest_harmonics(60, 67) < CHORD_MIN_RATIO, "a fifth collides at 3:2");
        assert!(closest_harmonics(60, 72) < CHORD_MIN_RATIO, "an octave collides");
        let p = PanelParams { scale: OctaveFootage::Ft8, ..PanelParams::default() };
        assert!((sounding_hz(69, &p) - 220.0).abs() < 0.01, "8' sounds an octave below");
    }

    /// The CC sweep sends every CC 0 to 119 the synth does not implement on that channel, once,
    /// and the mode block 120 to 123 on the three panel channels only; with Global on channel 1
    /// the mixer CCs are left out there only, and with Global on 16 a fourth channel is swept.
    /// Seen failing with `&&` turned to `||` in the Global test (channel 1 swept 0 CCs).
    #[test]
    fn the_cc_sweep_covers_every_unimplemented_cc_once() {
        let one = WireLayout { global_channel: 0, multi_channel: true };
        assert_eq!(swept_ccs(&one, 0).len(), 120 - 43 - 12);
        assert_eq!(swept_ccs(&one, 1).len(), 120 - 43);
        assert!(swept_ccs(&one, 1).contains(&mixer::CH1_VOLUME));
        assert!(!swept_ccs(&one, 0).contains(&mixer::CH1_VOLUME) && !swept_ccs(&one, 2).contains(&panel::DLPF_CUTOFF));
        assert_eq!(&swept_ccs(&one, 2)[swept_ccs(&one, 2).len() - 6..], &[96, 97, 98, 99, 100, 101], "selects and data entry last");
        let items = cc_items(&one);
        assert_eq!(items.len(), 65 + 77 + 77 + 3 * 4);
        let sixteen = WireLayout { global_channel: 15, multi_channel: true };
        assert_eq!(cc_channels(&sixteen), vec![0, 1, 2, 15]);
        assert_eq!(swept_ccs(&sixteen, 15).len(), 120 - 12);
        assert_eq!(cc_items(&sixteen).len(), 77 * 3 + 108 + 3 * 4);
        let ids: std::collections::BTreeSet<String> = cc_items(&sixteen).into_iter().map(|i| i.id).collect();
        assert_eq!(ids.len(), 77 * 3 + 108 + 3 * 4, "each (channel, CC) once");
    }

    /// The mode block never sends omni, mono or poly (124 to 127), never sends a mode message on
    /// the Global channel, and puts back only local control after 122. Seen failing with the
    /// block set back to 120 to 127 (24 mode items against 12).
    #[test]
    fn the_mode_block_stays_on_the_panel_channels_and_off_omni_mono_poly() {
        let sixteen = WireLayout { global_channel: 15, multi_channel: true };
        let items = cc_items(&sixteen);
        let mode: Vec<&Item> = items.iter().filter(|i| i.about["block"] == "mode").collect();
        assert_eq!(mode.len(), 12);
        for m in mode.iter().flat_map(|i| i.messages()) {
            let (ch, n) = (m[0] & 0x0F, m[1]);
            assert!(m[0] & 0xF0 == 0xB0 && ch < 3 && (120..=123).contains(&n), "{m:02X?} is a mode message on Global or 124 to 127");
        }
        let local = mode.iter().find(|i| i.id == "cc/ch2-cc122").unwrap();
        let Send::Messages(back) = &local.put_back else { panic!("122 puts local control back") };
        assert_eq!(back, &vec![vec![0xB1, 122, 127]]);
    }

    /// Volume and expression go back to 100, not to their loudest value 127. Seen failing with
    /// the RP-015 value 127 ("CC 7 put back at 127").
    #[test]
    fn volume_and_expression_go_back_below_their_loudest() {
        for n in [7u8, 11] {
            assert_eq!(reset_value(n), 100, "CC {n} put back at {}", reset_value(n));
        }
        let back = cc_items(&WireLayout::default()).into_iter().find(|i| i.id == "cc/ch2-cc007").unwrap().put_back;
        let Send::Messages(m) = back else { panic!("CC 7 has a put-back") };
        assert_eq!(m, vec![vec![0xB1, 7, 100]]);
    }

    /// A bend item's JSON as `analyze` writes it, LEFT's pitch per step in cents.
    fn bend_doc(steps: &[(u16, Option<f64>)]) -> Value {
        json!({
            "before_baseline": { "L.pitch_c": 0.4 }, "after_baseline": { "L.pitch_c": -0.2 },
            "steps": steps.iter().map(|(v, p)| json!({ "label": format!("bend {v}"), "metrics": { "L.pitch_c": p }, "verdict": { "changes": [] } })).collect::<Vec<_>>(),
        })
    }

    /// The bend range is read from the steps 512 either side of centre: 2 semitones when they
    /// move LEFT by 12.5 cents and the extremes are lost from the search window, 12 when those
    /// steps are lost too (None, RPN 0 left alone), None when nothing was read, and None for a
    /// reading between whole semitones, and None for a bend that moved nothing. Seen failing with
    /// the range read from the 16383 step, which leaves the search window (None against
    /// Some(2)), and with the 0..=24 bound the first hardware run used (Some(0) against None).
    #[test]
    fn the_bend_range_comes_from_the_steps_inside_the_search_window() {
        let two = bend_doc(&[(0, None), (7680, Some(0.1 - 12.5)), (8704, Some(0.1 + 12.4)), (16383, None)]);
        assert_eq!(bend_range_semitones(&two), Some(2));
        let twelve = bend_doc(&[(0, None), (7680, None), (8704, None), (16383, None)]);
        assert_eq!(bend_range_semitones(&twelve), None);
        assert_eq!(bend_range_semitones(&json!({})), None);
        let between = bend_doc(&[(7680, Some(0.1 - 9.4)), (8704, Some(0.1 + 9.4))]);
        assert_eq!(bend_range_semitones(&between), None, "1.5 semitones is not a whole range");
        let none = bend_doc(&[(7680, Some(0.2)), (8704, Some(0.0))]);
        assert_eq!(bend_range_semitones(&none), None, "a bend that did nothing is no reading, and RPN 0 is left alone");
    }

    /// The stop reset passes the probe path and the saver, sets no implemented field, centres
    /// the bend and lifts sustain on every swept channel, and puts RPN 0 back to the range given.
    /// Seen failing with the bend centring left out ("bend centred on 0").
    #[test]
    fn the_stop_reset_lifts_held_channel_state() {
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let patch = base().patch();
        let reset = channel_reset(&layout, Some(2));
        for m in &reset {
            assert!(message_refusal(&patch, &layout, m).is_none(), "{m:02X?}");
            if m[0] & 0xF0 == 0xB0 {
                let ch = m[0] & 0x0F;
                let implemented = (ch < 3 && panel::ALL.contains(&m[1])) || (ch == 0 && mixer::ALL.contains(&m[1]));
                assert!(!implemented, "{m:02X?} sets an implemented field");
            }
        }
        for ch in 0..3u8 {
            assert!(reset.contains(&vec![0xE0 | ch, 0x00, 0x40]), "bend centred on {ch}");
            assert!(reset.contains(&vec![0xD0 | ch, 0]), "pressure off on {ch}");
            let rpn0 = reset.windows(4).any(|w| w == [vec![0xB0 | ch, 101, 0], vec![0xB0 | ch, 100, 0], vec![0xB0 | ch, 6, 2], vec![0xB0 | ch, 38, 0]]);
            assert!(rpn0, "RPN 0 = 2 on {ch}");
        }
        assert!(reset.contains(&vec![0xB1, 64, 0]), "sustain off on channel 2");
        assert!(!channel_reset(&layout, None).iter().any(|m| m[0] & 0xF0 == 0xB0 && m[1] == 100 && m[2] == 0), "RPN 0 untouched when the RPN items did not run");
    }

    /// Standard normal noise from the xorshift source (Box-Muller).
    fn gauss(seed: &mut u32) -> f32 {
        let u1 = (0.5 * (noise(seed) + 1.0)).max(1e-7);
        let u2 = 0.5 * (noise(seed) + 1.0);
        (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
    }

    /// A pitch steadiness read from four pieces of pure noise scores as a change in under 0.2%
    /// of steps and never makes an item unsteady. Batches of 20 baselines, five steps per item,
    /// 3000 items. Seen failing with the floor at the baseline itself and std metrics in
    /// `unsteady` ("false effects 0.3%").
    #[test]
    fn a_four_piece_steadiness_reading_does_not_flag_noise() {
        let mut seed = 99u32;
        let sd4 = |seed: &mut u32| {
            let x: Vec<f32> = (0..4).map(|_| gauss(seed)).collect();
            let mean = x.iter().sum::<f32>() / 4.0;
            (x.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 3.0).sqrt()
        };
        let reading = |s: f32| -> Metrics { [("L.pitch_std_c".to_string(), s)].into_iter().collect() };
        let (mut flagged, mut unsteady_n, mut steps) = (0, 0, 0);
        for _ in 0..150 {
            let baselines: Vec<Metrics> = (0..21).map(|_| reading(sd4(&mut seed))).collect();
            let sigma = batch_sigma(&baselines);
            for w in baselines.windows(2) {
                unsteady_n += usize::from(unsteady(&w[0], &w[1], &sigma).is_some());
                for _ in 0..5 {
                    steps += 1;
                    flagged += usize::from(effect_verdict(&w[0], &w[1], &reading(sd4(&mut seed)), &sigma).effect >= 1.0);
                }
            }
        }
        let rate = flagged as f32 / steps as f32;
        assert!(rate < 0.002, "false effects {:.1}%", 100.0 * rate);
        assert_eq!(unsteady_n, 0, "unsteady {:.1}%", 100.0 * unsteady_n as f32 / 3000.0);
        let sigma = Metrics::new();
        let v = effect_verdict(&reading(1.0), &reading(1.0), &reading(0.0), &sigma);
        assert!(v.effect < 1.0, "a drop to zero is not a change: {}", v.effect);
    }

    /// The out-of-range item holds one key on LEFT at a time, with an in-range control at each
    /// end, and is not scored; the fold reading answers from the test each end can make. Seen
    /// failing with the item still scored ("scored": true).
    #[test]
    fn notes_off_the_keyboard_are_read_against_a_control_not_the_chord() {
        let items = message_items(&WireLayout::default(), chord_keys().unwrap());
        let item = items.iter().find(|i| i.id == "messages/notes-out-of-range").unwrap();
        assert!(!item.scored, "\"scored\": {}", item.scored);
        let keys: Vec<u8> = item.steps.iter().map(|s| match &s.notes {
            Notes::Keys { keys, .. } if keys.len() == 1 && keys[0].0 == 0 => keys[0].1,
            other => panic!("one key on LEFT, not {other:?}"),
        }).collect();
        assert_eq!(keys, vec![48, 36, 47, 96, 97, 108]);
        let r = fold_reading(&[(48, Some(-20.0), None), (36, Some(-25.0), Some(-22.0)), (47, Some(-60.0), Some(-21.0)), (96, Some(-24.0), None), (97, Some(-70.0), Some(-26.0)), (108, Some(-30.0), Some(-80.0))]);
        let answers: Vec<(u64, &str, Value)> = r["keys"].as_array().unwrap().iter().map(|k| (k["key"].as_u64().unwrap(), k["test"].as_str().unwrap(), k["answer"].clone())).collect();
        assert_eq!(answers, vec![(36, "sounds_as_itself", json!(true)), (47, "sounds_as_itself", json!(false)), (97, "folds", json!(true)), (108, "folds", json!(false))]);
    }

    /// A resume accepts what this probe can leave in the synth and nothing else. Seen failing
    /// with `left_by_this_probe` always true ("assertion failed: !left_by_this_probe(&r1,
    /// &theirs)").
    #[test]
    fn a_resume_tells_a_probe_image_from_someone_elses() {
        let r1 = filled_image(21, "Init Program");
        let base = base_image(&r1);
        assert!(left_by_this_probe(&r1, &r1));
        assert!(left_by_this_probe(&r1, &base));
        assert!(left_by_this_probe(&r1, &base.with_byte(448 + 24, 0xFF).unwrap()));
        assert!(left_by_this_probe(&r1, &all_keys_image(&base)));
        assert!(left_by_this_probe(&r1, &dump_alt_image(&base).0));
        let mut flood = base.clone();
        assert!(flood.set_cc(CcTarget::Panel(0), panel::DLPF_CUTOFF, 70));
        assert!(left_by_this_probe(&r1, &flood));
        let mut theirs = filled_image(5, "Brass Pad");
        assert!(theirs.set_cc(CcTarget::Panel(1), panel::DLPF_CUTOFF, 20));
        assert!(!left_by_this_probe(&r1, &theirs));
    }

    /// Every message every section can send passes the engine's probe-path rule and the speaker
    /// saver, no message is a program change or SysEx, and every image is an edit buffer.
    /// Seen failing with a program change added to the RPN put-back ("[C0, 00] is a program
    /// change").
    #[test]
    fn every_planned_message_passes_the_probe_path() {
        let base = base();
        let layout = WireLayout { global_channel: 3, multi_channel: true };
        let chord = chord_keys().unwrap();
        let mut items = byte_items(&base);
        items.extend(cc_items(&layout));
        items.extend(message_items(&layout, chord));
        items.extend(rpn_items(2));
        let patch = base.patch();
        let mut sent = cc_setup(&layout);
        sent.extend(all_messages(&items));
        assert!(sent.len() > 1000);
        for m in &sent {
            assert!(message_refusal(&patch, &layout, m).is_none(), "{m:02X?}: {:?}", message_refusal(&patch, &layout, m));
            assert!(!matches!(m[0] & 0xF0, 0xC0 | 0xF0), "{m:02X?} refused");
        }
        for item in &items {
            for img in item.images() {
                assert!(sysex::edit_buffer_image(&sysex::current_dump_image(3, img)).is_ok(), "{}", item.id);
            }
        }
    }

    /// The speaker saver refuses an image or a CC that would clamp, and passes a quiet one.
    /// Seen failing with `saver_refusal` checking a fresh default patch instead of the image (the
    /// hot image passed).
    #[test]
    fn the_saver_guard_refuses_a_hot_image_and_a_hot_cc() {
        let base = base();
        let mut hot = base.clone();
        for cc in [panel::DLPF_PEAK, panel::RESO_INT] {
            assert!(hot.set_cc(CcTarget::Panel(0), cc, 127));
        }
        assert!(hot.set_cc(CcTarget::Mixer, mixer::CH1_VOLUME, 127));
        assert!(saver_refusal(&hot).is_some());
        assert!(saver_refusal(&base).is_none());
        let layout = WireLayout::default();
        let mut p = hot.patch();
        p.set(CcTarget::Mixer, mixer::CH1_VOLUME, 90);
        assert!(message_saver_refusal(&p, &layout, &[0xB0, mixer::CH1_VOLUME, 127]).is_some());
        assert!(message_saver_refusal(&p, &layout, &[0xB0, mixer::CH1_VOLUME, 90]).is_none());
        assert!(message_saver_refusal(&p, &layout, &[0xB0, 3, 127]).is_none(), "an unimplemented CC sets no field");
    }

    fn metrics(pitch: f32, level: f32, h: [f32; 8]) -> Metrics {
        let mut m = Metrics::new();
        for p in PANEL_PREFIX {
            m.insert(format!("{p}.pitch_c"), pitch);
            m.insert(format!("{p}.level_db"), level);
            for (k, v) in h.iter().enumerate() {
                m.insert(format!("{p}.h{}_db", k + 1), *v + level);
            }
        }
        m.insert("centroid_c".into(), 1200.0 * 1500f32.log2());
        m.insert("level_db".into(), level);
        m.insert("attack_ms".into(), 60.0);
        m.insert("release_ms".into(), 50.0);
        m.insert("level_std_db".into(), 0.1);
        m
    }

    /// Deterministic noise in -1..1.
    fn noise(seed: &mut u32) -> f32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        (*seed as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Effect scoring flags a 3 cent pitch change, a 2 dB level change and a 3 dB change in one
    /// harmonic, and leaves steps that differ from the baselines by noise alone under 1. Seen
    /// failing with the threshold taken as the bare sigma, no 5x and no floor ("noise scored
    /// 1.95 on C.pitch_c").
    #[test]
    fn effect_scoring_flags_a_change_and_ignores_noise() {
        let shape = [0.0, -6.0, -9.5, -12.0, -14.0, -15.5, -17.0, -18.0];
        let mut seed = 7u32;
        let mut noisy = |amp_c: f32, amp_db: f32| {
            let mut h = shape;
            for v in &mut h {
                *v += 0.2 * noise(&mut seed);
            }
            metrics(amp_c * noise(&mut seed), -25.0 + amp_db * noise(&mut seed), h)
        };
        let baselines: Vec<Metrics> = (0..21).map(|_| noisy(0.3, 0.1)).collect();
        let sigma = batch_sigma(&baselines);
        assert!(sigma["L.pitch_c"] > 0.0 && sigma["L.pitch_c"] < 0.6, "{sigma:?}");
        for w in baselines.windows(3) {
            let v = effect_verdict(&w[0], &w[2], &w[1], &sigma);
            assert!(v.effect < 1.0, "noise scored {:.2} on {:?}", v.effect, v.top_metric);
            assert!(unsteady(&w[0], &w[2], &sigma).is_none());
        }
        let (b, a) = (&baselines[3], &baselines[4]);
        let mut step = noisy(0.3, 0.1);
        *step.get_mut("C.pitch_c").unwrap() += 3.0;
        let v = effect_verdict(b, a, &step, &sigma);
        assert!(v.effect >= 1.0 && v.top_metric.as_deref() == Some("C.pitch_c") && v.sign == 1, "{v:?}");

        let mut louder = noisy(0.3, 0.1);
        *louder.get_mut("level_db").unwrap() += 2.0;
        let v = effect_verdict(b, a, &louder, &sigma);
        assert_eq!((v.top_metric.as_deref(), v.sign), (Some("level_db"), 1), "{v:?}");

        let mut brighter = noisy(0.3, 0.1);
        *brighter.get_mut("R.h3_db").unwrap() += 3.0;
        let v = effect_verdict(b, a, &brighter, &sigma);
        assert_eq!(v.top_metric.as_deref(), Some("R.shape_db"), "{v:?}");

        let mut silent = noisy(0.3, 0.1);
        silent.remove("L.pitch_c");
        assert_eq!(effect_verdict(b, a, &silent, &sigma).effect, LOST_EFFECT);

        let again = effect_verdict(b, a, &step, &sigma);
        assert!(confirms(&effect_verdict(b, a, &step, &sigma), &again));
        let mut flat = noisy(0.3, 0.1);
        *flat.get_mut("C.pitch_c").unwrap() -= 3.0;
        assert!(!confirms(&again, &effect_verdict(b, a, &flat, &sigma)), "the opposite sign does not confirm");
        let mut drifted = noisy(0.3, 0.1);
        *drifted.get_mut("L.pitch_c").unwrap() += 4.0;
        assert!(unsteady(b, &drifted, &sigma).is_some());
    }

    /// Plan sizes for the expected run time, on an R1 whose unmapped bytes are zero but byte 4
    /// (spike (a) found 2 per panel and 1 in the mixer nonzero, so the real plan is a few items
    /// longer). Prints them; the assertions keep the plan from growing past a run of a few hours.
    #[test]
    fn plan_estimates() {
        let base = base_image(&ProgramImage::blank());
        let layout = WireLayout::default();
        let secs = |items: &[Item]| items.iter().map(|i| i.estimate().as_secs_f32()).sum::<f32>();
        let bytes = secs(&byte_items(&base));
        let ccs = secs(&cc_items(&layout));
        let msgs = secs(&message_items(&layout, chord_keys().unwrap())) + secs(&rpn_items(2));
        eprintln!("archaeology plan: bytes {:.1} min, ccs {:.1} min, messages {:.1} min", bytes / 60.0, ccs / 60.0, msgs / 60.0);
        assert!((40.0..90.0).contains(&(bytes / 60.0)), "{bytes}");
        assert!((15.0..40.0).contains(&(ccs / 60.0)), "{ccs}");
        assert!(msgs / 60.0 < 6.0, "{msgs}");
    }
}
