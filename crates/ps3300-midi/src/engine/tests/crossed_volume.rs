//! A channel volume turned on the synth while a level of the run's is on its way there.
use super::*;

/// A run writes its volumes up to every tick, so one can reach the synth just after the hand moved the
/// knob, and stand there. The knob's own message says where the hand left it, and the app took that for
/// what the synth holds. Seen failing without `volume_crossed`: the synth stayed at 24 and the app had 0.
#[test]
fn a_level_that_lands_after_the_knob_moved_does_not_stand() {
    let base = open_image(12, "Pad");
    let (e, _tx, mut w, t0) = fine_rig(&base);
    let fake = FakeSynth::with_panel_response(base);
    w.config.fake_synth = Some(fake.clone());
    let volume = mixer::CH_VOLUME[1];
    let on_the_synth = || fake.edit_buffer().unwrap().cc(CcTarget::Mixer, volume).unwrap();
    let ticket = e.arm_restore();
    e.write_restorable(ticket, &[(CcTarget::Mixer, volume, 24)], &[]).unwrap();
    // The hand shuts CENTER here. The 24 has not landed yet, and lands on top of it.
    let turned = Instant::now();
    w.send_tick(&e, at_tick(t0, 1));
    assert_eq!(on_the_synth(), 24);
    w.incoming_tx.send((turned, vec![0xB0, volume, 0])).unwrap();
    w.incoming(&e);
    w.send_tick(&e, at_tick(t0, 2));
    let center = e.read(|s| s.channels_under_run()).unwrap()[1];
    assert_eq!((center.set, center.level), (0, 0));
    assert_eq!(on_the_synth(), 0, "CENTER sounds on though the hand shut it");
    e.shutdown();
}
