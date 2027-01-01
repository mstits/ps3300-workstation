//! A knob turned on the synth while a sentence is said: what the sentence makes of it, the copy that
//! is kept, and that the stop still puts the player's own sound back to the last bit.

use super::*;

const LEFT: CcTarget = CcTarget::Panel(0);

impl Stage {
    fn live(&self, target: CcTarget, cc: u8) -> u8 {
        self.engine().live_patch().get(target, cc)
    }

    /// Turn a knob on the synth step by step, as it reports itself while a hand turns it.
    async fn turn(&self, panel: u8, cc: u8, steps: impl IntoIterator<Item = u8>) {
        for v in steps {
            self.synth.send_cc(panel, cc, v);
            tokio::time::sleep(Duration::from_millis(12)).await;
        }
    }

    fn turned(&self) -> Vec<(String, i16)> {
        self.phrase().turned.into_iter().map(|t| (t.control, t.steps)).collect()
    }

    /// Wait until the sentence has these knobs and no others, each where the hand left it. A hand's last
    /// value takes a tick or two more than its first. The dial reads in tenths of 0 to 10.
    async fn has(&self, knobs: &[(&str, u8)]) {
        let left = |v: u8| (f64::from(v) / 127.0 * 100.0).round() / 10.0;
        let want: Vec<(String, f64)> = knobs.iter().map(|k| (k.0.to_owned(), left(k.1))).collect();
        until(&format!("the sentence has {knobs:?}"), || self.phrase().turned.into_iter().map(|t| (t.control, t.left_at)).collect::<Vec<_>>() == want).await;
    }

    /// The values the synth was sent for `cc` of `panel` since message `from`.
    fn sent_to(&self, panel: u8, cc: u8, from: usize) -> Vec<u8> {
        self.synth.received_since(from).iter().filter(|m| m.len() == 3 && m[0] == 0xB0 | panel && m[1] == cc).map(|m| m[2]).collect()
    }
}

/// What Black cat's table holds for LEFT RESONATOR 1 where LEFT sounds, in steps of 127: the middle of
/// it, from which a turn is counted, and the highest.
fn reso_1_of_black_cat() -> (i16, u8) {
    let phrase = ps3300_core::phrase::find("Black cat", None).unwrap();
    let left = &phrase.file().frames.left;
    let knobs: Vec<u8> = left.bands.iter().zip(&left.volume).filter(|f| *f.1 > 0).filter_map(|f| f.0.map(|b| b[0])).collect();
    let mean = knobs.iter().map(|&k| f64::from(k)).sum::<f64>() / knobs.len() as f64;
    (mean.round() as i16, *knobs.iter().max().unwrap())
}

/// Turned under a held key, two knobs are carried on top of the sentence, and only those two. After
/// the stop the synth's own sound is back to the last bit, one of the two at a 10-bit setting among
/// it, and what was turned can still be kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_knob_turned_on_the_synth_stays_on_top_and_the_players_sound_comes_back() {
    let st = Stage::new("turned-key").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("LEFT opens", || st.volumes()[0] > 0).await;
    st.turn(0, panel::RESO_1, 60..=100).await;
    st.has(&[("LEFT RESONATOR 1", 100)]).await;
    st.turn(1, panel::DLPF_CUTOFF, (20..=40).rev()).await;
    st.has(&[("LEFT RESONATOR 1", 100), ("CENTER CUT OFF", 20)]).await;
    let (turned, (middle, highest)) = (st.turned(), reso_1_of_black_cat());
    assert!(turned[0].1 == 100 - middle && turned[1].1 < 0, "the middle of what the table does there is {middle}: {turned:?}");
    // It moves on, higher up than the table goes.
    let from = st.sent();
    st.synth.play_key(60, false);
    until("it is shut", || st.volumes() == [0; 3]).await;
    st.synth.play_key(60, true);
    until("LEFT opens again", || st.volumes()[0] > 0).await;
    until("the sentence is over", || !st.phrase().playing).await;
    let heard: std::collections::BTreeSet<u8> = st.sent_to(0, panel::RESO_1, from).into_iter().collect();
    assert!(heard.len() > 10 && heard.last() > Some(&highest), "the table goes to {highest}: {heard:?}");
    assert_eq!(st.turned(), turned, "nothing else was taken for a hand");
    st.synth.play_key(60, false);
    assert!(st.window.stop_window_policy(&id, "Stop was pressed"));
    st.home_again().await;
    let (name, kept) = st.window.keep_turned_phrase("Kept after the stop").unwrap();
    assert_eq!((name.as_str(), kept.len()), ("Kept after the stop", 2));
}

/// What a person sees turned is what is kept: a keep never reads an older turn than the status shows,
/// and after the stop it has the last step of the hand.
#[tokio::test(flavor = "multi_thread")]
async fn a_keep_is_never_behind_what_is_shown() {
    let st = Stage::new("turned-shown").await;
    let kept = || st.window.turned_phrase().map_or(0, |(_, knobs)| knobs[0].steps);
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("LEFT opens", || st.volumes()[0] > 0).await;
    let mut seen = std::collections::BTreeSet::new();
    for v in 60..=110 {
        st.synth.send_cc(0, panel::RESO_1, v);
        for _ in 0..6 {
            // The hand only goes up, so what is read second may be further on and not further back.
            let shown = st.turned().first().map_or(0, |t| t.1);
            assert!(kept() >= shown, "{shown} steps are shown and {} would be kept", kept());
            seen.insert(shown);
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    assert!(seen.len() > 5, "{seen:?}");
    st.synth.play_key(60, false);
    until("it is shut", || st.volumes() == [0; 3]).await;
    // 110 and 111 read the same on the dial.
    st.turn(0, panel::RESO_1, [112]).await;
    st.has(&[("LEFT RESONATOR 1", 112)]).await;
    // The status was told a moment ago. One more step, and a stop two ticks after it, before it is told again.
    st.synth.send_cc(0, panel::RESO_1, 113);
    until("the knob is in", || st.live(LEFT, panel::RESO_1) == 113).await;
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert!(st.window.stop_window_policy(&id, "Stop was pressed"));
    st.home_again().await;
    assert_eq!(kept(), 113 - reso_1_of_black_cat().0);
}

/// Put back to the sound as it was and stopped at once, no turn is left to keep.
#[tokio::test(flavor = "multi_thread")]
async fn as_it_was_and_a_stop_leave_nothing_to_keep() {
    let st = Stage::new("turned-back").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("LEFT opens", || st.volumes()[0] > 0).await;
    st.turn(0, panel::RESO_1, 60..=90).await;
    st.has(&[("LEFT RESONATOR 1", 90)]).await;
    let shown = st.phrase();
    st.synth.play_key(60, false);
    until("it is shut", || st.volumes() == [0; 3]).await;
    assert!(st.window.sentence_as_it_was());
    assert!(st.window.stop_window_policy(&id, "Stop was pressed"));
    st.home_again().await;
    assert_eq!(st.window.turned_phrase(), None);
    let none = st.window.keep_turned_phrase("Late").unwrap_err();
    assert!(none.starts_with("no knob that can be kept was turned on Black cat"), "{none}");
    // The click takes them away by itself, and does not wait for the run to tell it so.
    let played = &st.window.policies().played;
    played.turned(&shown);
    assert!(st.window.turned_phrase().is_some());
    played.moved(&PhraseMove { as_it_was: true, ..Default::default() });
    assert_eq!(st.window.turned_phrase(), None);
}

/// Everything the synth is sent comes back to the app, as an echo does. None of it is a hand.
#[tokio::test(flavor = "multi_thread")]
async fn the_sentences_own_echo_is_no_turn() {
    let st = Stage::new("turned-echo").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    let (mut read, mut echoed) = (st.sent(), 0);
    let end = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < end {
        let new = st.synth.received_since(read);
        read += new.len();
        for m in new.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[0] & 0x0F < 3) {
            st.synth.send_cc(m[0] & 0x0F, m[1], m[2]);
            echoed += 1;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(st.turned(), [], "after {echoed} echoes");
    }
    assert!(echoed > 200, "{echoed}");
    st.synth.play_key(60, false);
    assert!(st.window.stop_window_policy(&id, "Stop was pressed"));
}

/// An agent's run says it too: the knob is not taken from the run, as one is from an agent's sweep.
/// The copy is kept under a free name, the first one stays, and update_policy goes back to it.
#[tokio::test(flavor = "multi_thread")]
async fn keep_writes_a_copy_and_as_it_was_goes_back() {
    let st = Stage::new("turned-keep").await;
    let s = &st.r.server;
    let kept = async |name: &str| s.keep(Parameters(serde_json::from_value(json!({ "phrase": name })).unwrap())).await.unwrap();
    let none = kept("Early").await;
    assert!(none.is_error == Some(true) && text(&none).contains("no sentence has played yet"), "{}", text(&none));
    let started = s.run_policy(run(json!({ "duration_s": 60.0, "policy": { "name": "said", "phrase": { "name": "Black cat" } } }))).await.unwrap();
    let id = body(&started)["job_id"].as_str().unwrap().to_owned();
    running(s).await;
    until("it is shut before a key", || st.volumes() == [0; 3]).await;
    let none = kept("Early").await;
    assert!(none.is_error == Some(true) && text(&none).contains("no knob that can be kept was turned on Black cat"), "{}", text(&none));
    st.synth.play_key(60, true);
    until("LEFT opens", || st.volumes()[0] > 0).await;
    st.turn(0, panel::RESO_1, 60..=90).await;
    st.has(&[("LEFT RESONATOR 1", 90)]).await;
    assert!(st.engine().read(|s| s.hands.kept().is_empty()), "the knob was taken from the run");
    let answer = kept("Bright cat").await;
    assert_ne!(answer.is_error, Some(true), "{}", text(&answer));
    // 90 of 127 on a dial of 0 to 10.
    let turned = json!([{ "control": "LEFT RESONATOR 1", "left_at": 7.1, "steps": 90 - reso_1_of_black_cat().0 }]);
    assert_eq!(body(&answer)["phrase"], json!({ "name": "Bright cat", "turned": turned }));
    let copy = ps3300_core::phrase::find("Bright cat", s.phrases()).unwrap();
    let own = ps3300_core::phrase::find("Black cat", None).unwrap();
    assert_eq!((copy.says(), copy.frames()), (own.says(), own.frames()));
    // Taken names, one of them the app's own: numbered as a kept performance is, and no file is written over.
    for (taken, got) in [("Bright cat", "Bright cat 2"), ("Black cat", "Black cat 2"), ("Bright cat", "Bright cat 3")] {
        let again = kept(taken).await;
        assert_ne!(again.is_error, Some(true), "{taken}: {}", text(&again));
        assert_eq!(body(&again)["phrase"]["name"], got);
        assert!(s.phrases().unwrap().has(got));
    }
    let back = update(s, json!({ "job_id": id, "phrase": { "as_it_was": true } })).await;
    assert_ne!(back.is_error, Some(true), "{}", text(&back));
    until("the turn is gone", || st.turned().is_empty()).await;
    st.synth.play_key(60, false);
    until("it is shut", || st.volumes() == [0; 3]).await;
    // cancel_job is a PANIC, which sends no 10-bit return whether a knob was turned or not.
    assert!(st.window.stop_window_policy(&id, "enough"));
    st.home_again().await;
}
