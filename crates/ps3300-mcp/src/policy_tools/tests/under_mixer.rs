//! Modes under the mixer the person set: `ps3300_core::run_mixer` with real policies on the runner.

use super::keys::until;
use super::*;

const M: CcTarget = CcTarget::Mixer;

fn volumes(s: &Ps3300McpServer) -> [u8; 3] {
    s.engine().read(|st| mixer::CH_VOLUME.map(|cc| st.live_patch.get(M, cc)))
}

/// All replay and live dispatches must see the mixer's actual sounding levels.
/// What it does with them is tested beside it.
#[test]
fn the_runner_hears_the_levels_that_sound() {
    let src = include_str!("../../policy_tools.rs");
    let body = src.split_once("\nfn run_blocking(").and_then(|(_, rest)| rest.split_once("\n}\n")).expect("run_blocking").0;
    assert_eq!(body.matches(".tick_in_run_with_pitch(inputs.time_s, &inputs, &sees, pitch)").count(), 1);
    assert_eq!(body.matches(".tick_in_run(").count() + body.matches(".tick(").count(), 0);
}

/// A sound with every channel on at `volume`.
fn load(s: &Ps3300McpServer, volume: u8) {
    s.engine().write(|st| {
        let mut sound = HardwarePatch::default();
        for p in 0..3 {
            sound.set(M, mixer::CH_VOLUME[p], volume);
            sound.set(M, mixer::CH_ON[p], 127);
        }
        st.load_patch("a sound", sound);
    });
}

/// The person sets a control in the window.
fn turn(s: &Ps3300McpServer, cc: u8, value: u8) {
    s.engine().write(|st| {
        st.set_cc_live(M, cc, value);
        st.set_by_hand(M, cc);
    });
}

fn mode(name: &str, sensitivity_db: f32) -> Policy {
    Policy::new(policy::factory_at(name, sensitivity_db, Singing::default()).unwrap()).unwrap()
}

async fn with_edit_buffer(tag: &str) -> Rig {
    let r = rig(tag, None);
    // Sing's pots go in a dump, built on the synth's own edit buffer.
    r.fake.set_edit_buffer(ps3300_midi::ProgramImage::from_patch(&Default::default()));
    r.server.engine().request_current_dump();
    until("no edit buffer", || r.server.engine().has_edit_buffer()).await;
    r
}

/// Every mode the keys can play plays a key as loud on a sound with its channels at zero, low or
/// full, since nobody set them. With all three set by hand to 45 it passes that nowhere, and still
/// sounds. The mixer stands as it was after each.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_is_as_loud_as_ever_until_somebody_sets_a_volume() {
    let r = with_edit_buffer("mixer-start").await;
    let s = &r.server;
    let window = s.new_session();
    for name in ["talkbox", "match", "voice", "sing", "robot", "chirp", "weird"] {
        for (own, by_hand) in [(0, None), (30, None), (127, None), (0, Some(45))] {
            let case = format!("{name} on a sound at {own}, set to {by_hand:?}");
            load(s, own);
            if let Some(v) = by_hand {
                mixer::CH_VOLUME.iter().for_each(|&cc| turn(s, cc, v));
            }
            let set = by_hand.unwrap_or(own);
            let id = window.start_window_policy(mode(name, 0.0), Duration::from_secs(60)).unwrap();
            running(s).await;
            let most = || volumes(s).into_iter().max().unwrap();
            until(&format!("{case}: sounds with no key"), || most() == 0).await;
            r.fake.play_key(60, true);
            if by_hand.is_none() {
                until(&format!("{case}: passes no 60"), || most() > 60).await;
            } else {
                until(&format!("{case}: stays silent"), || most() > 0).await;
                for _ in 0..60 {
                    assert!(most() <= 45, "{case}: {:?}", volumes(s));
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            r.fake.play_key(60, false);
            assert!(window.stop_window_policy(&id, "the next"));
            ended(s, &id).await;
            assert_eq!(volumes(s), [set; 3], "{case}");
        }
    }
}

/// CENTER switched off by hand stays off through a mode whose setup switches it on, a swap of the
/// policy and the next mode, each of which says so until it is on again. A volume set in the run
/// limits the swapped policy and the next mode.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_says_which_panel_it_plays_is_off_and_leaves_it() {
    let r = with_edit_buffer("mixer-off").await;
    let s = &r.server;
    load(s, 100);
    turn(s, mixer::CH2_ON, 0);
    let window = s.new_session();
    let said = || s.engine().policy_status().and_then(|p| p.panels_off);
    let center = |s: &Ps3300McpServer| s.engine().read(|st| st.live_patch.get(M, mixer::CH2_ON));
    let mut volume = 60;
    for name in ["chirp", "match"] {
        let id = window.start_window_policy(mode(name, 0.0), Duration::from_secs(60)).unwrap();
        until(&format!("{name} says nothing"), || said().is_some()).await;
        assert_eq!(said().unwrap(), "CENTER is silent: CHANNEL 2 is switched off on the mixer. Switch it on to hear it");
        let limits = s.engine().read(|st| st.channels_under_run().unwrap()[0].limits);
        assert_eq!(limits, volume < 60, "{name}: set in the mode before");
        r.fake.play_key(60, true);
        volume -= 20;
        turn(s, mixer::CH1_VOLUME, volume);
        window.update_window_policy(&id, mode(name, 6.0)).unwrap();
        until("the swap was not taken", || s.job_json(&id).unwrap()["live"].to_string().contains("\"updates\":1")).await;
        for _ in 0..40 {
            assert!(volumes(s)[0] <= volume, "{name}: {:?}", volumes(s));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(center(s), 0, "{name}");
        let live = s.job_json(&id).unwrap();
        assert_eq!(live["live"]["mixer"][0]["set"], volume, "{live:#}");
        assert_eq!(live["live"]["mixer"][0]["limits"], true, "{live:#}");
        if name == "match" {
            turn(s, mixer::CH2_ON, 127);
            until("still said to be off", || said().is_none()).await;
        }
        r.fake.play_key(60, false);
        assert!(window.stop_window_policy(&id, "the next"));
        ended(s, &id).await;
        assert_eq!((volumes(s), center(s)), ([volume, 100, 100], if name == "match" { 127 } else { 0 }));
    }
}
