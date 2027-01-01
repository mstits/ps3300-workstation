//! Finds out at connect time whether the synth is in single-channel or
//! multi-channel MIDI mode (Global mode, PROG 11). The two modes take panel
//! parameters in different forms (NRPN on the Global channel, or plain CCs on
//! channels 1 to 3), and each mode silently ignores the other's form, so a
//! wrong guess means every knob move is dropped while SysEx loads still work.
//!
//! The probe reads the edit buffer, nudges one TEMPERAMENT pot in the
//! multi-channel form and reads it back. If the pot did not move it tries the
//! NRPN form. Whichever form the synth applied names the mode; the pot is then
//! put back.

use std::time::{Duration, Instant};

use ps3300_core::cc::panel;
use ps3300_core::hardware::{CcTarget, HardwarePatch};

use crate::layout::WireLayout;
use crate::sysex;

/// How long to wait for each edit-buffer reply.
pub const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);

pub const NO_EDIT_REPLY: &str = "no reply to the edit-buffer request";
/// Prefer LEFT C when a CC can restore it exactly.
const PROBE_PANEL: u8 = 0;
const PROBE_CC: u8 = panel::TEMPERAMENT[0];
/// How far the pot moves; far beyond the 10-bit round-trip error of one step.
const NUDGE: u8 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Baseline,
    TriedMulti { original: u8, nudged: u8 },
    TriedSingle { original: u8, nudged: u8 },
}

/// What the worker should do next.
#[derive(Debug, Clone, PartialEq)]
pub enum ProbeStep {
    /// Send these messages and keep waiting.
    Send(Vec<Vec<u8>>),
    /// The mode is known. Send `restore` to put the pot back. `edit_buffer`
    /// is what the synth held before the probe touched it.
    Detected { multi_channel: bool, restore: Vec<Vec<u8>>, edit_buffer: Box<HardwarePatch> },
    /// We read the sound but cannot safely finish probing. Adopt it without
    /// claiming the configured MIDI mode was confirmed.
    Unconfirmed { reason: &'static str, edit_buffer: Box<HardwarePatch> },
    /// No answer. Send `restore` (it may be empty) and keep the configured mode.
    GaveUp { reason: &'static str, restore: Vec<Vec<u8>> },
}

#[derive(Debug, Clone)]
pub struct ModeProbe {
    global_channel: u8,
    stage: Stage,
    pot: Pot,
    deadline: Instant,
    baseline: Option<HardwarePatch>,
}

#[derive(Debug, Clone, Copy)]
struct Pot(u8, u8);

impl Pot {
    fn form(self, global_channel: u8, multi_channel: bool, value: u8) -> Vec<Vec<u8>> {
        WireLayout { global_channel, multi_channel }
            .encode([0xB0 | self.0, self.1, value])
            .into_iter()
            .map(|m| m.to_vec())
            .collect()
    }

    fn value(self, patch: &HardwarePatch) -> u8 {
        patch.get(CcTarget::Panel(self.0), self.1)
    }

    fn exact(self, image: &sysex::ProgramImage) -> Option<u16> {
        image.ten_bit(CcTarget::Panel(self.0), self.1)
    }
}

/// The dump stores 10 bits, so a value can come back one step off.
fn landed(got: u8, want: u8) -> bool {
    got.abs_diff(want) <= 1
}

impl ModeProbe {
    /// Start probing; send the returned messages.
    pub fn start(global_channel: u8, now: Instant) -> (Self, Vec<Vec<u8>>) {
        let probe = Self { global_channel, pot: Pot(PROBE_PANEL, PROBE_CC), stage: Stage::Baseline, deadline: now + REPLY_TIMEOUT, baseline: None };
        (probe, vec![sysex::current_dump_request(global_channel)])
    }

    fn ask(&mut self, mut msgs: Vec<Vec<u8>>, now: Instant) -> ProbeStep {
        msgs.push(sysex::current_dump_request(self.global_channel));
        self.deadline = now + REPLY_TIMEOUT;
        ProbeStep::Send(msgs)
    }

    pub(crate) fn is_probe_pot(&self, target: CcTarget, cc: u8) -> bool {
        self.stage != Stage::Baseline && (target, cc) == (CcTarget::Panel(self.pot.0), self.pot.1)
    }

    pub(crate) fn watches(&self, target: CcTarget, cc: u8) -> bool {
        match self.stage {
            Stage::Baseline => matches!(target, CcTarget::Panel(_)) && panel::TEMPERAMENT.contains(&cc),
            _ => self.is_probe_pot(target, cc),
        }
    }

    pub(crate) fn holds_nudge(&self, image: &sysex::ProgramImage) -> bool {
        match self.stage {
            Stage::Baseline => false,
            Stage::TriedMulti { nudged, .. } | Stage::TriedSingle { nudged, .. } => {
                self.pot.exact(image) == Some(sysex::cc_to_10bit(nudged))
                    && self.baseline.as_ref().is_some_and(|p| p.metadata.name == image.name())
            }
        }
    }

    /// A 7-bit reading cannot establish reversibility. Both 512 and 516 can
    /// read as CC 64, but sending 64 always writes 516. Choose once from the
    /// matched reply and check the worker's copy after intervening edits.
    pub(crate) fn on_image(&mut self, reply: &sysex::ProgramImage, current: Option<&sysex::ProgramImage>, now: Instant) -> ProbeStep {
        let patch = reply.patch();
        let unconfirmed = |reason| ProbeStep::Unconfirmed { reason, edit_buffer: Box::new(patch.clone()) };
        if self.stage == Stage::Baseline {
            let mut pots = (0..3).flat_map(|p| panel::TEMPERAMENT.into_iter().map(move |cc| Pot(p, cc)));
            let Some(pot) = pots.find(|p| {
                let exact = Some(sysex::cc_to_10bit(p.value(&patch)));
                p.exact(reply) == exact && current.and_then(|i| p.exact(i)) == exact
            }) else {
                return unconfirmed("no TEMPERAMENT pot could be restored exactly by CC. Check the MIDI mode in Settings");
            };
            self.pot = pot;
        } else if let Stage::TriedMulti { original, nudged } | Stage::TriedSingle { original, nudged } = self.stage {
            let got = self.pot.exact(reply);
            if current.and_then(|i| self.pot.exact(i)) != got
                || (got != Some(sysex::cc_to_10bit(original)) && got != Some(sysex::cc_to_10bit(nudged)))
            {
                return unconfirmed("the TEMPERAMENT pot changed during mode detection");
            }
        }
        self.on_dump(&patch, now)
    }

    /// Step the 7-bit state machine. Physical replies must enter through
    /// `on_image` to retain the low bits needed for a reversible nudge.
    pub fn on_dump(&mut self, patch: &HardwarePatch, now: Instant) -> ProbeStep {
        let got = self.pot.value(patch);
        let g = self.global_channel;
        match self.stage {
            Stage::Baseline => {
                let nudged = if got < 64 { got + NUDGE } else { got - NUDGE };
                self.baseline = Some(patch.clone());
                self.stage = Stage::TriedMulti { original: got, nudged };
                self.ask(self.pot.form(g, true, nudged), now)
            }
            Stage::TriedMulti { original, nudged } if landed(got, nudged) => self.detected(true, original),
            Stage::TriedMulti { original, nudged } => {
                self.stage = Stage::TriedSingle { original, nudged };
                self.ask(self.pot.form(g, false, nudged), now)
            }
            Stage::TriedSingle { original, nudged } if landed(got, nudged) => self.detected(false, original),
            Stage::TriedSingle { .. } => ProbeStep::GaveUp {
                reason: "the synth applied neither the multi-channel CC nor the NRPN form",
                restore: Vec::new(),
            },
        }
    }

    fn detected(&mut self, multi_channel: bool, original: u8) -> ProbeStep {
        ProbeStep::Detected {
            multi_channel,
            restore: self.pot.form(self.global_channel, multi_channel, original),
            edit_buffer: Box::new(self.baseline.take().unwrap_or_default()),
        }
    }

    /// Retiring the channel stops the experiment. Undo only the last nudge,
    /// on its original channel. A baseline request has moved nothing.
    pub(crate) fn cancel(self, replaced: bool) -> ProbeStep {
        let restore = match self.stage {
            _ if replaced => Vec::new(),
            Stage::Baseline => Vec::new(),
            Stage::TriedMulti { original, .. } => self.pot.form(self.global_channel, true, original),
            Stage::TriedSingle { original, .. } => self.pot.form(self.global_channel, false, original),
        };
        ProbeStep::GaveUp { reason: "the Global channel changed during detection", restore }
    }

    /// Call every tick; returns a step only when a reply is overdue.
    pub fn on_tick(&self, now: Instant) -> Option<ProbeStep> {
        if now < self.deadline {
            return None;
        }
        let g = self.global_channel;
        Some(match self.stage {
            Stage::Baseline => ProbeStep::GaveUp {
                reason: NO_EDIT_REPLY,
                restore: Vec::new(),
            },
            Stage::TriedMulti { original, .. } | Stage::TriedSingle { original, .. } => ProbeStep::GaveUp {
                reason: "the synth stopped answering edit-buffer requests mid-probe",
                restore: [self.pot.form(g, true, original), self.pot.form(g, false, original)].concat(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake synth: applies only the form its mode accepts, answers dumps.
    struct Synth {
        multi: bool,
        global: u8,
        patch: HardwarePatch,
    }

    impl Synth {
        fn receive(&mut self, msgs: &[Vec<u8>]) -> Option<HardwarePatch> {
            let mut reply = None;
            let mut nrpn = (None, None);
            for m in msgs {
                if m[0] == 0xF0 {
                    reply = Some(self.patch.clone());
                    continue;
                }
                let (ch, cc, v) = (m[0] & 0x0F, m[1], m[2]);
                match (self.multi, cc) {
                    (true, _) if ch < 3 && panel::ALL.contains(&cc) => self.patch.set(CcTarget::Panel(ch), cc, v),
                    (false, 99) if ch == self.global => nrpn.0 = Some(v),
                    (false, 98) if ch == self.global => nrpn.1 = Some(v),
                    (false, 6) if ch == self.global => {
                        if let (Some(unit), Some(param)) = nrpn {
                            self.patch.set(CcTarget::Panel(2 - unit), param, v);
                        }
                    }
                    _ => {}
                }
            }
            reply
        }
    }

    fn run(multi: bool) -> (ProbeStep, Synth) {
        let mut synth = Synth { multi, global: 0, patch: HardwarePatch::default() };
        let before = Pot(PROBE_PANEL, PROBE_CC).value(&synth.patch);
        let now = Instant::now();
        let (mut probe, mut out) = ModeProbe::start(0, now);
        for _ in 0..4 {
            let dump = synth.receive(&out).expect("synth answers every request");
            match probe.on_dump(&dump, now) {
                ProbeStep::Send(m) => out = m,
                done => {
                    if let ProbeStep::Detected { restore, .. } = &done {
                        synth.receive(restore);
                    }
                    assert_eq!(Pot(PROBE_PANEL, PROBE_CC).value(&synth.patch), before, "pot restored");
                    return (done, synth);
                }
            }
        }
        panic!("probe never finished");
    }

    #[test]
    fn a_single_channel_probe_restores_the_selected_pot_on_success_cancel_and_timeout() {
        let now = Instant::now();
        let (mut probe, _) = ModeProbe::start(7, now);
        let mut image = sysex::ProgramImage::from_patch(&HardwarePatch::default());
        for cc in panel::TEMPERAMENT {
            image.set_ten_bit(CcTarget::Panel(0), cc, 512);
        }
        let cc = panel::TEMPERAMENT[0];
        image.set_cc(CcTarget::Panel(1), cc, 65);
        let ProbeStep::Send(multi) = probe.on_image(&image, Some(&image), now) else { panic!() };
        assert_eq!(multi[0], [0xb1, cc, 41]);
        let ProbeStep::Send(single) = probe.on_image(&image, Some(&image), now) else { panic!() };
        assert_eq!(single[..3], [vec![0xb7, 99, 1], vec![0xb7, 98, cc], vec![0xb7, 6, 41]]);
        let expected = vec![vec![0xb7, 99, 1], vec![0xb7, 98, cc], vec![0xb7, 6, 65]];
        let ProbeStep::GaveUp { restore, .. } = probe.clone().cancel(false) else { panic!() };
        assert_eq!(restore, expected);
        let Some(ProbeStep::GaveUp { restore, .. }) = probe.clone().on_tick(now + REPLY_TIMEOUT) else { panic!() };
        assert_eq!(restore[0], [0xb1, cc, 65]);
        assert_eq!(restore[1..], expected);
        image.set_cc(CcTarget::Panel(1), cc, 41);
        let ProbeStep::Detected { multi_channel: false, restore, .. } = probe.on_image(&image, Some(&image), now) else { panic!() };
        assert_eq!(restore, expected);
    }

    #[test]
    fn a_changed_low_bit_rules_out_the_pot_even_if_the_cc_matches() {
        let now = Instant::now();
        let (mut probe, _) = ModeProbe::start(0, now);
        let mut image = sysex::ProgramImage::from_patch(&HardwarePatch::default());
        let target = CcTarget::Panel(0);
        for cc in panel::TEMPERAMENT {
            image.set_cc(target, cc, 64);
        }
        let mut newer = image.clone();
        newer.set_ten_bit(target, panel::TEMPERAMENT[0], 512);
        let ProbeStep::Send(msgs) = probe.on_image(&image, Some(&newer), now) else { panic!() };
        assert_eq!(msgs[0], [0xb0, panel::TEMPERAMENT[1], 40]);
        for x in [512, sysex::cc_to_10bit(40) + 1, sysex::cc_to_10bit(39)] {
            newer.set_ten_bit(target, panel::TEMPERAMENT[1], x);
            assert!(matches!(probe.clone().on_image(&newer, Some(&newer), now), ProbeStep::Unconfirmed { .. }));
        }
    }

    #[test]
    fn detects_multi_channel() {
        let (step, _) = run(true);
        assert!(matches!(step, ProbeStep::Detected { multi_channel: true, .. }), "{step:?}");
    }

    #[test]
    fn detects_single_channel() {
        let (step, _) = run(false);
        assert!(matches!(step, ProbeStep::Detected { multi_channel: false, .. }), "{step:?}");
    }

    #[test]
    fn returns_the_untouched_edit_buffer() {
        let (step, _) = run(false);
        let ProbeStep::Detected { edit_buffer, .. } = step else { panic!() };
        assert_eq!(Pot(PROBE_PANEL, PROBE_CC).value(&edit_buffer), Pot(PROBE_PANEL, PROBE_CC).value(&HardwarePatch::default()));
    }

    #[test]
    fn gives_up_without_a_reply() {
        let now = Instant::now();
        let (probe, _) = ModeProbe::start(0, now);
        assert_eq!(probe.on_tick(now), None);
        assert!(matches!(probe.on_tick(now + REPLY_TIMEOUT), Some(ProbeStep::GaveUp { .. })));
    }

    #[test]
    fn nudge_stays_in_range_at_both_ends() {
        for v in [0u8, 63, 64, 127] {
            let mut p = HardwarePatch::default();
            p.set(CcTarget::Panel(PROBE_PANEL), PROBE_CC, v);
            let (mut probe, _) = ModeProbe::start(0, Instant::now());
            let ProbeStep::Send(msgs) = probe.on_dump(&p, Instant::now()) else { panic!() };
            let nudged = msgs[0][2];
            assert!(nudged <= 127 && nudged.abs_diff(v) == NUDGE);
        }
    }
}
