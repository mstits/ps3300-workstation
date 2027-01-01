//! What the player keeps as it is, in the way of a sentence.

use ps3300_core::codec::SgWaveform;

use super::*;

const LEFT: Pin = Pin::Panel(0);
const ATTACKS: [Pin; 3] = [Pin::Attack(0), Pin::Attack(1), Pin::Attack(2)];
/// Kept too, and no sentence has a use for it.
const CLOCK: Pin = Pin::Control(CcTarget::Mixer, mixer::SH_CLOCK);
/// Black cat on another patch. The app's own sentences share one, so between them nothing shows of what
/// a patch alone sets.
const SLOW: &str = "Slow cat";
/// LEFT's attack and wave form as each of the two patches has them.
const LEFT_OF_BLACK: [u8; 2] = [0, 25];
const LEFT_OF_SLOW: [u8; 2] = [76, 0];
const MOMENT: Duration = Duration::from_millis(200);

impl Rig {
    fn with_slow_cat(tag: &str) -> Self {
        let r = Self::new(tag);
        let mut file = phrase::find("Black cat", None).unwrap().file().clone();
        let left = file.patch.panel_mut(0);
        (left.em_attack, left.sg_waveform) = (Some(0.6), Some(SgWaveform::Triangle));
        r.server.phrases().unwrap().save_new(SLOW, &file).unwrap();
        r
    }

    fn keep(&self, pins: &[Pin]) {
        self.engine.write(|s| pins.iter().for_each(|&pin| _ = s.keep(pin)));
    }

    /// Keep LEFT in a moment it sounds, so that it goes on sounding.
    fn keep_left_open(&mut self) {
        self.until("LEFT sounds", |r| r.engine.write(|s| s.live_patch.get(CcTarget::Mixer, mixer::CH_VOLUME[0]) > 0 && s.keep(LEFT)));
    }

    fn let_go(&self, pins: &[Pin]) {
        self.engine.write(|s| pins.iter().for_each(|&pin| _ = s.hands.let_go(pin)));
    }

    /// Have the run go over to `name`.
    fn go_over(&mut self, name: &str) {
        self.sw.choose_sentence(name).unwrap();
        self.until("the other one stands ready", |r| r.live().is_some_and(|l| l.name == name));
    }

    /// LEFT's attack and wave form on the synth. A sentence's patch sets them and no tick of it does.
    fn left(&self) -> [u8; 2] {
        let image = self.synth.edit_buffer().unwrap();
        [panel::EM_ATTACK, panel::SG_WAVEFORM].map(|cc| image.cc(CcTarget::Panel(0), cc).unwrap())
    }
}

/// The start asks again after the page did, so what is kept after the press stops it too. Seen failing
/// with `free_to_move` letting everything through.
#[test]
fn a_kept_panel_it_has_to_change_is_named_and_nothing_starts_over_it() {
    let mut r = Rig::new("kept");
    r.keep(&[LEFT, CLOCK]);
    assert_eq!(r.sw.sentence_ready(false), Ok(()), "none is chosen");
    r.sw.choose_sentence("Black cat").unwrap();
    let no = r.sw.sentence_ready(false).unwrap_err();
    assert_eq!((no.why.as_str(), no.mute_call, no.let_go), ("You keep LEFT as it is, and this has to change it.", false, vec![LEFT]));

    let sent = r.synth.received().len();
    r.pick(StageMode::Sentence);
    r.until("the start is refused", |r| r.sw.problem().is_some());
    assert!(r.sw.problem().unwrap().contains("You keep LEFT as it is"), "{:?}", r.sw.problem());
    assert!(r.sw.mode() == StageMode::Off && r.engine.policy_status().is_none());
    assert_eq!(r.synth.received_since(sent), Vec::<Vec<u8>>::new());

    r.let_go(&[LEFT]);
    assert_eq!(r.sw.sentence_ready(false), Ok(()), "the clock may stay kept");
    r.hear("Black cat");
    r.pick(StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

/// Kept while it plays, LEFT stands still, its volume where it was. Let go of once the sentence is over,
/// it is shut with the other two, speaks again, and all of it goes back at the end. Seen failing with
/// the run looking at nothing again: LEFT stood open.
#[test]
fn kept_while_it_runs_a_panel_stands_still_and_moves_again_once_let_go() {
    let mut r = Rig::new("kept-runs");
    r.hear("Black cat");
    assert_eq!(r.sw.sentence_kept(), []);
    r.keep_left_open();
    r.keep(&[CLOCK]);
    assert_eq!(r.sw.sentence_kept(), [LEFT]);
    r.until("the other two are shut after it", |r| r.live().is_some_and(|l| !l.playing) && r.volumes()[1..] == [0; 2]);
    r.stays(MOMENT, "LEFT stands open", |r| r.volumes()[0] > 0);
    r.let_go(&[LEFT]);
    assert_eq!(r.sw.sentence_kept(), []);
    r.until("LEFT is shut with them", |r| r.volumes() == [0; 3]);
    assert!(r.live().is_some_and(|l| !l.playing), "it is not said again for it");
    assert!(r.sw.say_sentence());
    r.until("LEFT speaks", |r| r.live().is_some_and(|l| l.playing) && r.volumes()[0] > 0);
    r.pick(StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
    assert_eq!(r.sw.sentence_kept(), []);
}

/// A sentence with another patch goes round what is kept, and lays it there once that is let go of. Seen
/// failing with nothing laid then.
#[test]
fn what_a_patch_alone_sets_is_laid_once_the_player_lets_go() {
    let mut r = Rig::with_slow_cat("kept-patch");
    r.hear("Black cat");
    r.go_over(SLOW);
    r.until("it brings its own patch", |r| r.left() == LEFT_OF_SLOW);
    for (pins, named, meanwhile) in [(&[LEFT][..], LEFT, LEFT_OF_BLACK), (&ATTACKS, ATTACKS[0], [LEFT_OF_BLACK[0], LEFT_OF_SLOW[1]])] {
        r.go_over("Black cat");
        r.until("Black cat's patch is back", |r| r.left() == LEFT_OF_BLACK);
        r.keep(pins);
        r.go_over(SLOW);
        r.until("it goes round what is kept", |r| r.left() == meanwhile);
        r.stays(MOMENT, "and leaves it", |r| r.left() == meanwhile);
        assert_eq!(r.sw.sentence_kept(), [named]);
        r.let_go(pins);
        r.until("its patch is laid there", |r| r.left() == LEFT_OF_SLOW);
        assert_eq!(r.sw.sentence_kept(), []);
    }
    r.pick(StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

/// Only what was let go of is laid. A knob the player turned in the window as it runs, and does not
/// keep, stays where they put it. Seen failing with the whole patch laid.
#[test]
fn letting_go_of_one_thing_leaves_what_the_player_moved_elsewhere() {
    let mut r = Rig::with_slow_cat("kept-moved");
    r.hear("Black cat");
    r.keep(&[LEFT]);
    r.go_over(SLOW);
    let theirs = (CcTarget::Panel(1), panel::EM_ATTACK, 90);
    r.engine.write(|s| s.set_ccs_live(&[theirs]));
    r.let_go(&[LEFT]);
    r.until("its patch is laid on LEFT", |r| r.left() == LEFT_OF_SLOW);
    r.stays(MOMENT, "CENTER stands as it was put", |r| r.engine.live_patch().get(theirs.0, theirs.1) == theirs.2);
}

/// A knob the player turned on the synth is theirs in the sentence, on a kept panel too, and stays where
/// they left it as they let go of the panel. Once they have taken the turn back, the patch is laid there
/// like anywhere else. Seen failing with the patch laid over the turn, and with it laid on no knob that
/// can be turned.
#[test]
fn a_knob_turned_on_the_synth_outlasts_letting_go_of_its_panel() {
    const PEAK: u8 = 70;
    /// LEFT's PEAK as both patches have it.
    const OF_THE_PATCH: u8 = 0;
    let mut r = Rig::with_slow_cat("kept-turned");
    let peak = |r: &Rig| r.synth.edit_buffer().unwrap().cc(CcTarget::Panel(0), panel::DLPF_PEAK).unwrap();
    assert_ne!(peak(&r), OF_THE_PATCH, "the player's own is another");
    r.hear("Black cat");
    // It can be heard before the last of its patch is on the synth.
    r.until("its patch is on the synth", |r| peak(r) == OF_THE_PATCH);
    for taken_back in [false, true] {
        r.go_over("Black cat");
        r.keep(&[LEFT]);
        r.go_over(SLOW);
        for v in 60..=PEAK {
            r.synth.turn_knob(0, panel::DLPF_PEAK, v);
            std::thread::sleep(Duration::from_millis(12));
        }
        // To its last step, 70 of 127 on a dial of 0 to 10. The sentence takes it a tick after the live
        // patch has it, and a turn taken back between the two is a turn again.
        r.until("the sentence has the knob where it was left", |r| r.live().is_some_and(|l| l.turned.iter().map(|t| t.left_at).eq([5.5])));
        assert_eq!(r.engine.live_patch().get(CcTarget::Panel(0), panel::DLPF_PEAK), PEAK);
        if taken_back {
            assert!(r.server.sentence_as_it_was());
            r.until("the turn is taken back", |r| r.live().is_some_and(|l| l.turned.is_empty()));
            assert_eq!(peak(&r), PEAK, "LEFT is still kept");
        }
        r.let_go(&[LEFT]);
        r.until("its patch is laid on LEFT", |r| r.left() == LEFT_OF_SLOW);
        let at = if taken_back { OF_THE_PATCH } else { PEAK };
        r.until("the knob is where it belongs", |r| peak(r) == at);
        r.stays(MOMENT, "and stays there", |r| peak(r) == at && r.live().is_some_and(|l| l.turned.is_empty() == taken_back));
    }
    r.pick(StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

/// Let go of while it waits for the lift, a panel falls silent with the other two. A patch is of no use
/// to it any more and is not laid. Seen failing with the run looking at nothing again, and with the
/// patch laid.
#[test]
fn let_go_of_as_it_waits_for_the_lift_a_panel_is_shut_and_no_more() {
    let mut r = Rig::with_slow_cat("kept-rests");
    r.hear("Black cat");
    r.keep_left_open();
    r.go_over(SLOW);
    r.key(true);
    r.until("the key says it", |r| r.live().is_some_and(|l| l.playing));
    r.stop_under_the_key();
    r.until("the other two are shut", |r| r.sw.sentence_rests() && r.volumes()[1..] == [0; 2]);
    r.stays(MOMENT, "LEFT stands open", |r| r.volumes()[0] > 0);
    assert_eq!(r.sw.sentence_kept(), [LEFT]);
    r.let_go(&[LEFT]);
    assert_eq!(r.sw.sentence_kept(), []);
    r.until("LEFT is shut with them", |r| r.volumes() == [0; 3]);
    r.stays(MOMENT, "it waits for the lift", |r| {
        r.sw.sentence_stands() == Stands::Rests { keys: true } && r.volumes() == [0; 3] && r.left() == LEFT_OF_BLACK
    });
    r.key(false);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

/// The patch sets the attack once, as the sentence starts. Kept from then on it stands where the
/// sentence has it, and nothing is in its way. One that wants another attack names what is. Seen failing
/// with the player's own sound asked about, and with `run_going` not asked.
#[test]
fn a_kept_attack_is_named_only_where_the_sentence_that_runs_wants_another() {
    let mut r = Rig::with_slow_cat("kept-attack");
    r.hear("Black cat");
    r.keep(&ATTACKS);
    let of_black = r.sw.sentence_kept();
    r.go_over(SLOW);
    let of_slow = r.sw.sentence_kept();
    r.go_over("Black cat");
    r.pick(StageMode::Off);
    let end = Instant::now() + PATIENCE;
    while r.engine.live_patch() != r.home.patch() {
        assert!(Instant::now() < end, "the player's sound is back");
        std::thread::sleep(Duration::from_millis(1));
    }
    let of_none = r.sw.sentence_kept();
    assert_eq!((of_black, of_slow, of_none), (vec![], vec![ATTACKS[0]], vec![]), "the last is asked before the switch has seen the run end");
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

/// A page that starts a sentence of its own lays its own sound first, so what is kept is held against
/// that one and not against the sound on the synth. Seen failing with it letting everything through.
#[test]
fn a_page_with_a_sound_of_its_own_asks_with_that_one() {
    let r = Rig::new("kept-own");
    r.keep(&ATTACKS);
    let mut s = Sentence::new(None, None);
    s.name = Some("Black cat".into());
    let policy = s.policy(false).unwrap();
    let mut own = r.engine.live_patch();
    assert_eq!(r.sw.free_to_move(&policy, &own).unwrap_err().let_go, ATTACKS);
    for (target, cc, value) in policy.setup_beside_rules(&own) {
        own.set(target, cc, value);
    }
    assert_eq!(r.sw.free_to_move(&policy, &own), Ok(()));
}
