//! A stand-in for the synth's SysEx side, for tests with no hardware.
//!
//! Put one in [`crate::EngineConfig::fake_synth`] and the engine's worker
//! hands it every message it would send to the port; its replies come back
//! as if the synth had sent them. It answers a program dump request (1Dh)
//! with the slot's image (4Dh), stores a program dump (4Dh) and answers with
//! a status (23h, load completed, unless told otherwise), and does the same
//! for the edit buffer (11h and 41h). Once given an identity it answers the
//! Device Inquiry. Keys played on it with `play_key` reach the engine as the
//! real keyboard's notes do. The engine reports itself connected to it. It answers a dump request
//! at once and in order, unless a test holds its replies back and sends each when it says
//! ([`FakeSynth::set_hold_replies`]).
//!
//! Tests can also switch to [`FakeSynth::demo`] with [`crate::Engine::set_demo`].
//! This variant updates its edit buffer on each control change and reports notes
//! and patch changes via [`FakeSynth::take_demo`]. It keeps no message log and
//! ignores Device Inquiry so measurements cannot be saved against a real unit.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::{CcTarget, ProgramSlot};

use crate::sysex::{self, KorgExclusive, PROGRAM_BYTES, PS3300_MODEL_ID, ProgramImage};

/// Status function the synth sends for "data load completed".
pub const STATUS_LOAD_COMPLETED: u8 = 0x23;
/// Status function for "data error".
pub const STATUS_DATA_ERROR: u8 = 0x29;

struct State {
    programs: HashMap<u8, ProgramImage>,
    edit_buffer: Option<ProgramImage>,
    probe_at_start: bool,
    /// Status function sent after a dump is received; `None` sends nothing.
    status_reply: Option<u8>,
    /// Store program dumps; false answers with the status but keeps the old image.
    store: bool,
    /// Answer dump requests; false stays silent.
    answer_reads: bool,
    /// The next stored program keeps this byte at this offset instead.
    wrong_byte: Option<(usize, u8)>,
    /// The Device Inquiry reply, F0 to F7; `None` stays silent.
    identity_reply: Option<Vec<u8>>,
    received: Vec<Vec<u8>>,
    /// When each message in `received` was handed over.
    received_at: Vec<Instant>,
    /// Hold dump replies back in `held`, oldest first, until a test releases them.
    hold_replies: bool,
    held: VecDeque<Vec<u8>>,
    /// A released reply follows the request's real clock. Keyboard and panel events
    /// belong to the worker's next logical tick, including in virtual-time tests.
    keyboard: Vec<(Option<Instant>, Vec<u8>)>,
    /// What a demo's sound has not taken yet; `None` in a test's stand-in.
    demo: Option<Vec<DemoEvent>>,
}

/// Events a demo keeps for its sound when nobody takes them: a sound that stopped taking them
/// costs no more than this, and the newest patch is kept whatever was dropped.
const DEMO_EVENTS: usize = 4096;

/// One thing the demo's sound must do, in the order the engine sent them.
#[derive(Debug, Clone, PartialEq)]
pub enum DemoEvent {
    /// Strike (`velocity` over 0) or let go of a key on one panel, 0 LEFT to 2 RIGHT.
    Note { panel: u8, note: u8, velocity: u8 },
    /// Let go of every key on a panel; `at_once` cuts the sound too.
    AllOff { panel: u8, at_once: bool },
    /// The edit buffer as it stands now.
    Patch(Box<ProgramImage>),
}

#[derive(Clone)]
pub struct FakeSynth {
    inner: Arc<Mutex<State>>,
}

impl Default for FakeSynth {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for FakeSynth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.state();
        f.debug_struct("FakeSynth").field("programs", &s.programs.len()).field("received", &s.received.len()).finish_non_exhaustive()
    }
}

impl FakeSynth {
    /// No programs stored; dumps are stored and answered with 23h.
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(State {
                programs: HashMap::new(),
                edit_buffer: None,
                probe_at_start: false,
                status_reply: Some(STATUS_LOAD_COMPLETED),
                store: true,
                answer_reads: true,
                wrong_byte: None,
                identity_reply: None,
                received: Vec::new(),
                received_at: Vec::new(),
                hold_replies: false,
                held: VecDeque::new(),
                keyboard: Vec::new(),
                demo: None,
            })),
        }
    }

    /// Test a complete connection including the panel CCs used to detect MIDI mode.
    pub fn with_panel_response(image: ProgramImage) -> Self {
        let fake = Self::new();
        fake.set_edit_buffer(image);
        fake.state().probe_at_start = true;
        fake
    }

    pub(crate) fn probe_at_start(&self) -> bool {
        self.state().probe_at_start
    }

    /// The demo's synth, holding `image` in its edit buffer.
    pub fn demo(image: ProgramImage) -> Self {
        let fake = Self::new();
        {
            let mut s = fake.state();
            s.demo = Some(vec![DemoEvent::Patch(Box::new(image.clone()))]);
            s.edit_buffer = Some(image);
        }
        fake
    }

    /// Whether this is the demo's synth ([`FakeSynth::demo`]).
    pub fn is_demo(&self) -> bool {
        self.state().demo.is_some()
    }

    /// What the demo was sent since the last call, oldest first. Empty for a test's stand-in.
    pub fn take_demo(&self) -> Vec<DemoEvent> {
        self.state().demo.as_mut().map(std::mem::take).unwrap_or_default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_program(&self, slot: ProgramSlot, image: ProgramImage) {
        self.state().programs.insert(slot.absolute(), image);
    }

    pub fn program(&self, slot: ProgramSlot) -> Option<ProgramImage> {
        self.state().programs.get(&slot.absolute()).cloned()
    }

    pub fn set_edit_buffer(&self, image: ProgramImage) {
        self.state().edit_buffer = Some(image);
    }

    pub fn edit_buffer(&self) -> Option<ProgramImage> {
        self.state().edit_buffer.clone()
    }

    /// The status function sent after each dump, or `None` for silence.
    pub fn set_status_reply(&self, function: Option<u8>) {
        self.state().status_reply = function;
    }

    /// Answer program dumps with the status but keep the old image.
    pub fn set_store(&self, store: bool) {
        self.state().store = store;
    }

    /// Stay silent on dump requests (1Dh and 11h).
    pub fn set_answer_reads(&self, answer: bool) {
        self.state().answer_reads = answer;
    }

    /// The next stored program keeps `value` at `offset` instead of what was sent.
    /// Panics on an offset past the program: a test that corrupts another byte than the one it
    /// names would prove nothing.
    pub fn keep_wrong_byte_once(&self, offset: usize, value: u8) {
        assert!(offset < PROGRAM_BYTES, "offset {offset} is past the {PROGRAM_BYTES} bytes of a program");
        self.state().wrong_byte = Some((offset, value));
    }

    /// Hold back every dump reply (41h and 4Dh) from now on, each with what the synth held when it
    /// was asked, until [`FakeSynth::release_reply`] sends it: a synth that answers late, or out of
    /// order. Off, a reply comes at once, as before. Turned off again, the replies still held stay
    /// held.
    pub fn set_hold_replies(&self, hold: bool) {
        self.state().hold_replies = hold;
    }

    /// How many dump replies are held back.
    pub fn replies_held(&self) -> usize {
        self.state().held.len()
    }

    /// Send the held reply at `index`, 0 the oldest; the engine reads it at its next tick, with the
    /// keyboard's notes. False when there is none there.
    pub fn release_reply(&self, index: usize) -> bool {
        let mut s = self.state();
        let Some(reply) = s.held.remove(index) else { return false };
        s.keyboard.push((Some(Instant::now()), reply));
        true
    }

    /// Answer the Device Inquiry as a Korg device with this family, member and firmware
    /// (family 0xEE, member 1 is the PS-3300). Silent on it until this is called.
    pub fn set_identity(&self, family: u16, member: u16, version: [u8; 4]) {
        let lo_hi = |v: u16| [(v & 0x7F) as u8, ((v >> 7) & 0x7F) as u8];
        let mut reply = vec![0xF0, 0x7E, 0x00, 0x06, 0x02, 0x42];
        reply.extend(lo_hi(family));
        reply.extend(lo_hi(member));
        reply.extend(version.map(|b| b & 0x7F));
        reply.push(0xF7);
        self.state().identity_reply = Some(reply);
    }

    /// Every message it was handed, in order.
    pub fn received(&self) -> Vec<Vec<u8>> {
        self.state().received.clone()
    }

    /// The messages from index `from` on, for a reader that polls without copying the rest.
    pub fn received_since(&self, from: usize) -> Vec<Vec<u8>> {
        let s = self.state();
        s.received[from.min(s.received.len())..].to_vec()
    }

    /// Every message it was handed, with the moment it was handed over.
    pub fn received_timed(&self) -> Vec<(Instant, Vec<u8>)> {
        let s = self.state();
        s.received_at.iter().copied().zip(s.received.iter().cloned()).collect()
    }

    /// Press (`on`) or release a key on its own keyboard. The PS-3300 FS sends these on channel 1
    /// at velocity 64 whatever the touch (reference/measured-response.md, keyboard over USB); the
    /// engine reads them at its next tick as it reads the real port.
    pub fn play_key(&self, note: u8, on: bool) {
        let msg = if on { vec![0x90, note & 0x7F, 64] } else { vec![0x80, note & 0x7F, 64] };
        self.state().keyboard.push((None, msg));
    }

    /// Send control change `cc` at `value` on zero-based `channel`, as the FS sends a front-panel
    /// control on its KBD/KNOB port (its MIDI chart lists mixer CCs 18 to 20 and 22 to 24 as
    /// transmitted). The engine reads it at its next tick, with the keyboard's notes.
    pub fn send_cc(&self, channel: u8, cc: u8, value: u8) {
        self.state().keyboard.push((None, vec![0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F]));
    }

    /// Turn a control of its own front panel: its edit buffer moves, and the message leaves as with
    /// [`FakeSynth::send_cc`], which leaves the edit buffer where the engine last put it.
    pub fn turn_knob(&self, channel: u8, cc: u8, value: u8) {
        let msg = vec![0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F];
        let mut s = self.state();
        s.play(&msg);
        s.keyboard.push((None, msg));
    }

    /// The keyboard notes played and the replies released since the last call, oldest first.
    pub(crate) fn take_keyboard(&self) -> Vec<(Option<Instant>, Vec<u8>)> {
        std::mem::take(&mut self.state().keyboard)
    }

    /// The program dumps (4Dh) it was handed, as slot and image.
    pub fn program_writes(&self) -> Vec<(ProgramSlot, ProgramImage)> {
        self.received().iter().filter_map(|m| match sysex::dump_image(m) {
            Some((Some(slot), image)) => Some((slot, image)),
            _ => None,
        })
        .collect()
    }

    /// Take one outgoing message and return what the synth would send back.
    pub(crate) fn answer(&self, msg: &[u8]) -> Vec<Vec<u8>> {
        let mut s = self.state();
        if s.demo.is_some() {
            s.play(msg);
        } else {
            if s.probe_at_start {
                s.play(msg);
            }
            s.received.push(msg.to_vec());
            s.received_at.push(Instant::now());
        }
        if msg == sysex::DEVICE_INQUIRY {
            return s.identity_reply.clone().into_iter().collect();
        }
        let Ok(m) = KorgExclusive::decode(msg, PS3300_MODEL_ID.len()) else { return Vec::new() };
        if m.model_id != PS3300_MODEL_ID {
            return Vec::new();
        }
        let g = m.channel;
        let status = |f: Option<u8>| f.map(|f| KorgExclusive { channel: g, model_id: PS3300_MODEL_ID.to_vec(), function: f, data: Vec::new() }.encode().unwrap_or_default());
        match m.function {
            sysex::FUNC_PROGRAM_DUMP_REQUEST if m.data.len() == 2 && s.answer_reads => {
                let slot = ProgramSlot::new(m.data[0], m.data[1]);
                let reply = s.programs.get(&slot.absolute()).map(|i| sysex::program_dump(g, slot, i));
                s.dump_reply(reply)
            }
            sysex::FUNC_CURRENT_DUMP_REQUEST if s.answer_reads => {
                let reply = s.edit_buffer.as_ref().map(|i| sysex::current_dump_image(g, i));
                s.dump_reply(reply)
            }
            sysex::FUNC_PROGRAM_DUMP | sysex::FUNC_CURRENT_DUMP => {
                let Some((slot, image)) = sysex::dump_image(msg) else {
                    return status(Some(STATUS_DATA_ERROR)).into_iter().collect();
                };
                if s.store {
                    let mut bytes = *image.as_bytes();
                    if let Some((at, v)) = s.wrong_byte.take() {
                        bytes[at] = v;
                    }
                    let kept = ProgramImage::from_bytes(&bytes).unwrap_or(image);
                    match slot {
                        Some(slot) => {
                            s.programs.insert(slot.absolute(), kept);
                        }
                        None => {
                            s.hand_over(DemoEvent::Patch(Box::new(kept.clone())));
                            s.edit_buffer = Some(kept);
                        }
                    }
                }
                status(s.status_reply).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }
}

impl State {
    /// A dump reply on its way out: sent now, or held back ([`FakeSynth::set_hold_replies`]).
    fn dump_reply(&mut self, reply: Option<Vec<u8>>) -> Vec<Vec<u8>> {
        if self.hold_replies {
            self.held.extend(reply);
            return Vec::new();
        }
        reply.into_iter().collect()
    }

    /// Keep `event` for the demo's sound; nothing in a test's stand-in. Patches in a row keep the
    /// newest only, as a run of control changes between two reads is one new sound.
    fn hand_over(&mut self, event: DemoEvent) {
        let Some(events) = self.demo.as_mut() else { return };
        if let (DemoEvent::Patch(_), Some(last @ DemoEvent::Patch(_))) = (&event, events.last_mut()) {
            *last = event;
            return;
        }
        if events.len() >= DEMO_EVENTS {
            // Nobody is taking them. Every key is let go, so none sounds on for a lost note-off.
            let patch = events.iter().rev().find(|e| matches!(e, DemoEvent::Patch(_))).cloned();
            events.clear();
            events.extend((0..3).map(|panel| DemoEvent::AllOff { panel, at_once: true }));
            events.extend(patch);
        }
        events.push(event);
    }

    /// A channel message, as the synth in multi-channel mode takes it: panels on channels 1 to 3,
    /// the mixer on whichever channel is Global. The two share no CC number.
    fn play(&mut self, msg: &[u8]) {
        let &[status, a, b] = msg else { return };
        let (kind, channel) = (status & 0xF0, status & 0x0F);
        match kind {
            0x80 | 0x90 if channel < 3 => {
                let velocity = if kind == 0x90 { b } else { 0 };
                self.hand_over(DemoEvent::Note { panel: channel, note: a & 0x7F, velocity });
            }
            0xB0 if (a == 120 || a == 123) && channel < 3 => self.hand_over(DemoEvent::AllOff { panel: channel, at_once: a == 120 }),
            0xB0 => {
                let target = if mixer::ALL.contains(&a) {
                    CcTarget::Mixer
                } else if panel::ALL.contains(&a) && channel < 3 {
                    CcTarget::Panel(channel)
                } else {
                    return;
                };
                let Some(image) = self.edit_buffer.as_mut() else { return };
                if image.set_cc(target, a, b) {
                    let now = Box::new(image.clone());
                    self.hand_over(DemoEvent::Patch(now));
                }
            }
            _ => {}
        }
    }
}

/// A program image with every byte set, as one read from a synth might be:
/// the markers, `name` at offset 16, and a fixed pseudo-random fill (by
/// `seed`) everywhere else, so names, unmapped bytes and the low bits of
/// every 10-bit field all carry data a blank image would not.
pub fn filled_image(seed: u32, name: &str) -> ProgramImage {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut b: Vec<u8> = (0..PROGRAM_BYTES)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 16) as u8
        })
        .collect();
    b[0..4].copy_from_slice(b"MXER");
    for p in 0..3 {
        let base = 64 + p * 192;
        b[base..base + 4].copy_from_slice(b"PNEL");
    }
    let name: Vec<u8> = name.bytes().filter(|c| (0x20..0x7F).contains(c)).take(32).collect();
    b[16..48].fill(b' ');
    b[16..16 + name.len()].copy_from_slice(&name);
    ProgramImage::from_bytes(&b).unwrap_or_else(ProgramImage::blank)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A test that names a byte past the program is told so. Seen failing with the offset clamped:
    /// the last byte was corrupted in its place and nothing was said.
    #[test]
    #[should_panic(expected = "offset 640 is past the 640 bytes of a program")]
    fn a_wrong_byte_past_the_program_is_refused() {
        FakeSynth::new().keep_wrong_byte_once(PROGRAM_BYTES, 1);
    }

    /// A dump reply held back carries what the synth held when it was asked, and goes when and in
    /// the order the test says; a reply asked for with the hold off comes at once, and a status is
    /// never held. Seen failing with `dump_reply` sending at once whatever the hold says.
    #[test]
    fn dump_replies_held_back_go_when_the_test_says() {
        let synth = FakeSynth::new();
        let (pad, brass, slot) = (filled_image(1, "Pad"), filled_image(2, "Brass"), ProgramSlot::new(0, 3));
        synth.set_edit_buffer(pad.clone());
        synth.set_program(slot, brass.clone());
        let ask = sysex::current_dump_request(0);
        assert_eq!(synth.answer(&ask), [sysex::current_dump_image(0, &pad)], "at once");

        synth.set_hold_replies(true);
        assert!(synth.answer(&ask).is_empty() && synth.answer(&sysex::program_dump_request(0, slot)).is_empty());
        assert_eq!(synth.answer(&sysex::current_dump_image(0, &brass)).len(), 1, "the status comes at once");
        assert_eq!(synth.replies_held(), 2);
        assert!(synth.take_keyboard().is_empty());

        let before = Instant::now();
        assert!(synth.release_reply(1) && synth.release_reply(0) && !synth.release_reply(0));
        let after = Instant::now();
        synth.play_key(64, true);
        synth.send_cc(2, 22, 8);
        let mut queue = synth.take_keyboard();
        assert_eq!(queue.split_off(2), [(None, vec![0x90, 64, 64]), (None, vec![0xB2, 22, 8])]);
        assert!(queue.iter().all(|(t, _)| t.is_some_and(|at| (before..=after).contains(&at))));
        let released: Vec<_> = queue.into_iter().map(|(_, msg)| msg).collect();
        assert_eq!(released, [sysex::program_dump(0, slot, &brass), sysex::current_dump_image(0, &pad)], "out of order, as asked");
    }
}
