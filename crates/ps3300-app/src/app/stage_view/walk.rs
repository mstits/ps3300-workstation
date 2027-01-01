//! Every mode walked by a hand that knows nothing: it is chosen and left alone, then a key is held on the
//! synth, then someone talks. The whole window runs over a fake synth, with a made-up voice and a made-up
//! synth on the inputs, and nothing on the page is set by the test.

use super::super::stage_play::words::{self, Tells};
use super::tests::{Rig, SR};
use super::*;
use crate::app::stage::tests::window::frames_until;
use crate::app::{DEFAULT_WINDOW, MIN_WINDOW};
use egui_kittest::Harness;
use ps3300_audio::voice::synthetic;
use std::sync::atomic::Ordering;

const PATIENCE_MS: u64 = 20_000;

/// "Ah", "ee" and "oo" by turns on a pitch that moves, half a second each with a short rest between.
pub(super) fn talk() -> Vec<f32> {
    let vowels = [synthetic::AH, synthetic::EE, synthetic::OO];
    let speaks = |t: f32| t % 0.5 < 0.42;
    synthetic::voice(SR, 6.0, |t| speaks(t).then(|| 55.0 + 4.0 * (t * 2.1).sin()), |t| if speaks(t) { 0.8 } else { 0.0 }, |t| vowels[(t / 0.5) as usize % 3].to_vec(), None)
}

/// What the order rows ask and say at each step, in every mode: a key alone opens a panel, so what the
/// page says it plays is true, no mode waits for a voice, and each order goes once it is obeyed. Seen
/// failing with TALKBOX's key voice taken out of its policy: its panels stayed shut under the key.
/// With `PS3300_WALK_DIR` set the mode is left alone for ten seconds, and the page at
/// both sizes is kept there at each step.
#[test]
fn every_mode_walked_from_its_choice_to_a_voice() {
    let dir = std::env::var_os("PS3300_WALK_DIR").map(std::path::PathBuf::from);
    for (n, words) in words::WORDS.iter().enumerate() {
        let mode = words.mode;
        let mut rig = Rig::new(&format!("walk-{n}"), Some(talk()));
        let step = |rig: &mut Rig, name: &str, wait_ms: u64| {
            let until = Instant::now() + Duration::from_millis(if dir.is_some() { wait_ms } else { 100 });
            frames_until(&mut rig.h, |_| Instant::now() >= until, 2 * PATIENCE_MS);
            let Some(dir) = &dir else { return };
            for (size, what) in [(MIN_WINDOW, "small"), (DEFAULT_WINDOW, "large")] {
                rig.h.set_size(size.into());
                let settled = Instant::now() + Duration::from_millis(250);
                frames_until(&mut rig.h, |_| Instant::now() >= settled, PATIENCE_MS);
                rig.h.render().unwrap().save(dir.join(format!("{n}_{}_{name}_{what}.png", words::title(mode).to_lowercase()))).unwrap();
            }
        };
        if mode != StageMode::Off {
            rig.h.state_mut().press_mode(mode, StageMode::Off);
            rig.until(|h| h.state().stage_page.test_player().trouble == Trouble::None, "it runs");
        }
        // A voice is an offer in all of them.
        let rows = |rig: &Rig| words::rows(rig.player()).into_iter().map(|r| (r.tells, r.text)).collect::<Vec<_>>();
        let mut asks = vec![(Tells::Order, "PRESS A KEY".to_owned())];
        asks.extend((!words.order.is_empty()).then(|| (Tells::Offer, words.order.to_owned())));

        step(&mut rig, "1_chosen", 10_000);
        assert_eq!(rows(&rig), asks, "{mode:?} chosen and left alone");

        rig.fake.play_key(60, true);
        rig.plays.store(true, Ordering::SeqCst);
        asks[0] = (Tells::Notes, "C4".into());
        rig.until(|h| words::rows(h.state().stage_page.test_player())[0].text == "C4", "the key is seen");
        // The synth's own key sounds on a panel that is open, as its line says.
        let true_of_it = |h: &Harness<'static, Ps3300App>| {
            let at = h.state().stage_page.test_player();
            at.sent.iter().any(|s| s.on && s.volume > 0.0) && words::rows(at)[0].line == words.held
        };
        rig.until(true_of_it, "the key sounds, as its line says");
        step(&mut rig, "2_key", 2_500);
        rig.until(true_of_it, "and it still does");
        assert_eq!(rows(&rig), asks, "{mode:?} with a key held");

        rig.voiced.store(true, Ordering::SeqCst);
        if asks.len() > 1 {
            asks[1] = (Tells::Fact, "HEARD".into());
            rig.until(|h| h.state().stage_page.test_player().heard, "the voice is heard");
        }
        step(&mut rig, "3_voice", 2_500);
        rig.until(|h| words::rows(h.state().stage_page.test_player()).iter().map(|r| (r.tells, r.text.clone())).eq(asks.iter().cloned()), "the voice's order is gone");

        // Then the voice stops over the same key, which has it back.
        if asks.len() > 1 {
            rig.voiced.store(false, Ordering::SeqCst);
            rig.until(|h| !h.state().stage_page.test_player().heard, "the voice is gone");
            let on = Instant::now() + Duration::from_millis(500);
            frames_until(&mut rig.h, |_| Instant::now() >= on, PATIENCE_MS);
            rig.until(true_of_it, "after the voice the key sounds, as its line says");
        }

        rig.fake.play_key(60, false);
        rig.h.state_mut().choose_stage_mode(StageMode::Off);
        rig.until(|h| h.state().stage_switch.run().is_none(), "it stops");
    }
}
