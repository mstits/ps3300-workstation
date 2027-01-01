//! A sound gone back to stands between the steps of a control change again, and what a dump would
//! spoil is refused in words.
use std::thread;

use super::*;

const LEFT: CcTarget = CcTarget::Panel(0);
const RIGHT: CcTarget = CcTarget::Panel(2);

/// An engine on a synth whose every control stands between two steps.
struct Rig {
    engine: Arc<Engine>,
    synth: FakeSynth,
    home: ProgramImage,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn every_control() -> impl Iterator<Item = (CcTarget, u8)> {
    let mixer = mixer::ALL.into_iter().map(|cc| (CcTarget::Mixer, cc));
    mixer.chain((0..3u8).flat_map(|p| panel::ALL.into_iter().map(move |cc| (CcTarget::Panel(p), cc))))
}

fn off_the_steps(sound: &HardwarePatch) -> ProgramImage {
    let mut image = ProgramImage::from_patch(sound);
    for (target, cc) in every_control() {
        let Some(x) = image.ten_bit(target, cc) else { continue };
        let mut off = image.clone();
        off.set_ten_bit(target, cc, if x > 1000 { x - 3 } else { x + 3 });
        if off.cc(target, cc) == image.cc(target, cc) {
            image = off;
        }
    }
    image
}

fn until(what: &str, mut is: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !is() {
        assert!(Instant::now() < end, "not in 10 s: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

impl Rig {
    /// Under the curve the pots go by control change, as the other controls do.
    fn new() -> Self {
        Self::under(ps3300_core::pot_law::InUse::CURVE)
    }

    fn under(pot_law: ps3300_core::pot_law::InUse) -> Self {
        let home = off_the_steps(&HardwarePatch::default());
        let synth = FakeSynth::with_panel_response(home.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, pot_law, ..Default::default() });
        until("the sound is read", || engine.image_on_synth().as_ref() == Some(&home));
        Self { engine, synth, home }
    }

    fn holds(&self) -> ProgramImage {
        self.synth.edit_buffer().unwrap()
    }

    fn load(&self, sound: HardwarePatch) {
        self.engine.write(|s| s.load_patch("a sound", sound.clone()));
        until("the sound is there", || self.holds().patch() == sound && self.engine.image_on_synth() == Some(self.holds()));
    }

    /// What the worker answers, asked again while the reason passes by itself.
    fn low_bits(&self, sound: &ProgramImage) -> LowBits {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match self.engine.return_low_bits(sound.clone()).unwrap().recv_timeout(Duration::from_secs(5)).unwrap() {
                Err(no) if no.passes && Instant::now() < end => thread::sleep(Duration::from_millis(5)),
                answer => return answer,
            }
        }
    }

    fn dumps(&self) -> usize {
        self.synth.received().iter().filter(|m| is_edit_buffer_dump(m)).count()
    }

    fn differ(&self) -> usize {
        let now = self.holds();
        every_control().filter(|&(t, cc)| now.ten_bit(t, cc) != self.home.ten_bit(t, cc)).count()
    }
}

/// Every control goes to another setting and back by control changes, and stands on a step. One dump
/// puts each where it stood, a second is not sent, and a control that reads otherwise is left.
#[test]
fn one_dump_puts_every_control_back_to_its_last_bit() {
    let r = Rig::new();
    let mut other = HardwarePatch::default();
    let moved = [(LEFT, panel::DLPF_CUTOFF), (LEFT, panel::SG_FINE), (RIGHT, panel::EM_ATTACK), (RIGHT, panel::TEMPERAMENT[4]), (CcTarget::Mixer, mixer::CH_VOLUME[1])];
    for (target, cc) in moved {
        other.set(target, cc, if other.get(target, cc) > 60 { 20 } else { 100 });
    }
    r.load(other);
    r.load(r.home.patch());
    assert_eq!((r.differ(), r.dumps()), (moved.len(), 0), "back on the steps, by control changes");
    assert_eq!(r.low_bits(&r.home), Ok(moved.len()));
    assert_eq!((r.differ(), r.dumps()), (0, 1));
    assert_eq!(r.engine.image_on_synth(), Some(r.home.clone()));
    assert_eq!((r.low_bits(&r.home), r.dumps()), (Ok(0), 1), "nothing is left to send");

    let mut elsewhere = r.home.patch();
    elsewhere.set(LEFT, panel::DLPF_CUTOFF, 33);
    r.load(elsewhere);
    assert_eq!((r.low_bits(&r.home), r.holds().cc(LEFT, panel::DLPF_CUTOFF)), (Ok(0), Some(33)), "a control that reads otherwise is no part of it");
}

/// Under a measured table the pots go by a dump of their own, which keeps what each was asked for.
/// This one leaves them as the synth has them.
#[test]
fn the_pots_have_their_own_way_back_under_a_table() {
    const POT: u8 = panel::TEMPERAMENT[4];
    for (law, back) in [(ps3300_core::pot_law::InUse::CURVE, 2), (shipped_table(), 1)] {
        let r = Rig::under(law);
        let mut to = r.home.clone();
        for cc in [panel::EM_ATTACK, POT] {
            to.set_ten_bit(RIGHT, cc, to.ten_bit(RIGHT, cc).unwrap() - 1);
            assert_eq!(to.cc(RIGHT, cc), r.home.cc(RIGHT, cc), "on the same step");
        }
        assert_eq!(r.low_bits(&to), Ok(back));
        assert_eq!(r.holds().ten_bit(RIGHT, POT) == to.ten_bit(RIGHT, POT), back == 2);
    }
}

/// No dump goes while a run's last note still sounds, nor from a copy that is not the whole sound
/// yet: one with a panel's attack hold still in it, which would keep its keys silent, or one behind
/// an edit whose control change has not left.
#[test]
fn a_dump_waits_for_the_whole_sound() {
    let e = Engine::start(EngineConfig { midi_enabled: false, pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
    e.shutdown();
    let (_, mut w) = worker(&e, WireLayout::default());
    let home = off_the_steps(&e.live_patch());
    w.config.fake_synth = Some(FakeSynth::with_panel_response(home.clone()));
    let on_steps = ProgramImage::from_patch(&e.live_patch());
    let not_yet = Err(("the synth does not have the whole sound yet".to_string(), true));
    let answer = |w: &mut Worker| w.low_bits(&e, &home).map_err(|no| (no.why, no.passes));

    w.last_dump = Some(on_steps.clone());
    w.owners[0][60] = 1 << POLICY_OWNERS.trailing_zeros();
    assert_eq!(answer(&mut w), Err(("controls or notes are still on their way".to_string(), true)));
    w.owners[0][60] = 0;
    w.last_dump = Some(on_steps.with_attack_hold(1, true));
    assert_eq!(answer(&mut w), not_yet);
    w.last_dump = Some(on_steps.clone());
    e.write(|s| drop(s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 100)));
    assert_eq!(answer(&mut w), not_yet);
    w.last_dump.as_mut().unwrap().set_ten_bit(LEFT, panel::DLPF_CUTOFF, sysex::cc_to_10bit(100));
    let others = every_control().filter(|&c| c != (LEFT, panel::DLPF_CUTOFF) && home.ten_bit(c.0, c.1) != on_steps.ten_bit(c.0, c.1)).count();
    assert_eq!((answer(&mut w), others > 0), (Ok(others), true));
}

/// A dump replaces every control. None goes with the speaker saver off, while a program is written or
/// while a key is down, and none that would round a knob turned on the synth. A knob that the sound
/// itself puts elsewhere is in no dump's way.
#[test]
fn a_dump_that_would_spoil_something_is_refused() {
    let r = Rig::new();
    let mut other = r.home.patch();
    other.set(LEFT, panel::DLPF_CUTOFF, 100);
    r.load(other);
    r.load(r.home.patch());
    let refused = |r: &Rig, to: &ProgramImage| r.low_bits(to).map_err(|no| (no.why, no.passes));
    r.engine.write(|s| s.limiter.speaker_saver = false);
    assert_eq!(refused(&r, &r.home), Err(("the speaker saver is off, and no dump goes without it".into(), false)));
    r.engine.write(|s| s.limiter.speaker_saver = true);
    let writing = r.engine.try_lock_slot_write().unwrap();
    assert_eq!(refused(&r, &r.home), Err(("a program is being written".into(), false)));
    drop(writing);
    r.synth.play_key(60, true);
    until("the key is heard", || !r.engine.status().keyboard_notes_seen.held.is_empty());
    assert_eq!(refused(&r, &r.home), Err(("a key is down or something plays".into(), false)));
    r.synth.play_key(60, false);
    until("the key is up", || r.engine.status().keyboard_notes_seen.held.is_empty());

    r.synth.send_cc(RIGHT.channel(), panel::EM_RELEASE, 90);
    until("the knob is heard", || r.engine.image_on_synth().unwrap().cc(RIGHT, panel::EM_RELEASE) == Some(90));
    let mut to = r.home.clone();
    to.set_ten_bit(RIGHT, panel::EM_RELEASE, r.engine.image_on_synth().unwrap().ten_bit(RIGHT, panel::EM_RELEASE).unwrap());
    let why = "a knob was turned on the synth, which tells the app no more than its step";
    for (sound, when) in [(&to, "RIGHT stays"), (&r.home, "turned after the sound went back")] {
        assert_eq!((refused(&r, sound), r.dumps()), (Err((why.into(), false)), 0), "{when}, so its knob would be rounded");
    }
    r.load(r.home.patch());
    assert_eq!((r.low_bits(&r.home), r.differ(), r.dumps()), (Ok(2), 0, 1), "the sound puts that knob back itself");
}
