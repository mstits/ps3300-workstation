//! A performance kept by one run of the app and opened by another, on the fake synth.

use super::*;
use ps3300_audio::{AudioHub, HubInput};
use ps3300_core::codec::cc_to_bipolar;
use ps3300_core::keep::Pin;
use ps3300_core::phrase::LivePhrase;
use ps3300_core::pot_law::InUse;
use ps3300_core::preset::PresetLibrary;
use ps3300_core::scala::{TuningCorrection, pot_sounds};
use ps3300_midi::{Engine, EngineConfig, FakeSynth, WireLayout};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// One run of the app: its own engine, synth, settings and folder, and the synth's sound coming in.
struct App {
    window: Ps3300McpServer,
    synth: FakeSynth,
    dir: PathBuf,
    _return: Fed,
}

/// A run with no length outlives a test that fails, and the test's runtime waits for it.
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.engine().panic_confirmed(Duration::from_secs(2));
        self.engine().shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl App {
    async fn start(tag: &str, holds: &ProgramImage) -> Self {
        Self::with(tag, holds, |_| {}).await
    }

    async fn with(tag: &str, holds: &ProgramImage, config: impl FnOnce(&mut EngineConfig)) -> Self {
        let app = Self::on(tag, FakeSynth::with_panel_response(holds.clone()), config);
        until("the edit buffer is read", || app.engine().image_on_synth().as_ref() == Some(holds)).await;
        app
    }

    fn on(tag: &str, synth: FakeSynth, config: impl FnOnce(&mut EngineConfig)) -> Self {
        let dir = ps3300_core::test_dir::fresh(&format!("performances-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, ..Default::default() };
        config(&mut c);
        // Call is muted at every launch.
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let heard = Fed::new(&hub, Role::Synth);
        let server = Ps3300McpServer::with_hub(Some(&dir), Engine::start(c), PresetLibrary::new(dir.join("presets")), hub);
        Self { window: server.window_session(), synth, dir, _return: heard }
    }

    fn engine(&self) -> &Arc<Engine> {
        self.window.engine()
    }

    fn agent(&self) -> Ps3300McpServer {
        self.window.new_session()
    }

    /// The file `name` as this run of the app left it, for one that finds nothing else.
    fn hand_over(&self, name: &str, to: &App) {
        let file = |app: &App| app.dir.join("performances").join(format!("{name}{EXTENSION}"));
        std::fs::create_dir_all(to.dir.join("performances")).unwrap();
        std::fs::copy(file(self), file(to)).unwrap();
    }

    fn phrase(&self) -> LivePhrase {
        self.engine().policy_status().and_then(|p| p.phrase).expect("a sentence runs")
    }

    async fn says(&self, name: &str) -> String {
        let id = self.window.start_window_policy(said(name), None::<Duration>).unwrap();
        until("the sentence stands ready", || self.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
        id
    }

    async fn silent(&self, job: &str) {
        self.window.stop_window_policy(job, "the test is over");
        until("the run has ended", || self.window.window_policy_ended(job).is_some() && !self.engine().policy_return().0).await;
    }

    fn volumes(&self) -> [u8; 3] {
        let image = self.synth.edit_buffer().unwrap();
        mixer::CH_VOLUME.map(|cc| image.cc(CcTarget::Mixer, cc).unwrap())
    }

    /// "Black cat" with its melody at 0, so that its panels stand where the tuning puts them.
    async fn holds_its_key(&self) -> String {
        let job = self.says("Black cat").await;
        self.window.move_window_phrase(&job, serde_json::from_value(json!({ "pitch": 0.0 })).unwrap()).unwrap();
        until("the melody is flat", || self.phrase().controls.pitch == 0.0).await;
        job
    }

    /// How far COARSE and FINE put LEFT and CENTER from their key while the sentence is on a C, cents.
    async fn tuned_on_a_c(&self) -> [f64; 2] {
        until("the sentence stands ready", || self.engine().policy_status().is_some_and(|p| p.phrase.is_some()) && self.volumes() == [0; 3]).await;
        self.synth.play_key(60, true);
        until("it is well into it", || self.phrase().progress > 0.2 && self.volumes()[0] > 0).await;
        let image = self.synth.edit_buffer().unwrap();
        self.synth.play_key(60, false);
        until("it is shut", || self.volumes() == [0; 3]).await;
        [0, 1].map(|p| {
            let knob = |cc, range| f64::from(cc_to_bipolar(image.cc(CcTarget::Panel(p), cc).unwrap(), range));
            100.0 * knob(panel::SG_COARSE, 7.0) + knob(panel::SG_FINE, 100.0)
        })
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A sound with knobs turned by hand to between two 7-bit steps, a pot among them.
fn by_hand() -> ProgramImage {
    let mut patch = HardwarePatch::default();
    patch.set(CcTarget::Panel(0), panel::DLPF_PEAK, 31);
    patch.set(CcTarget::Mixer, mixer::SH_CLOCK, 77);
    let mut image = ProgramImage::from_patch(&patch);
    for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701), (2, panel::TEMPERAMENT[4], 515)] {
        assert!(image.set_ten_bit(CcTarget::Panel(p), cc, value));
    }
    image
}

fn plain() -> ProgramImage {
    ProgramImage::from_patch(&Default::default())
}

fn said(name: &str) -> Policy {
    Policy::from_json(&json!({ "name": format!("says {name}"), "phrase": { "name": name } })).unwrap()
}

fn table() -> InUse {
    let law = InUse::read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-core/tests/fixtures/pot_law_synthetic.json"));
    assert!(law.table());
    law
}

/// The app's own phrase of that name.
fn own(name: &str) -> Arc<ps3300_core::phrase::Phrase> {
    ps3300_core::phrase::find(name, None).unwrap()
}

/// C and the note Black cat has by itself sharp by some cents, and FINE.
fn sharp(cents: f32) -> Option<TuningCorrection> {
    let mut pots = [0.0; 12];
    pots[usize::from(own("Black cat").home_key() % 12)] = cents / 2.0;
    pots[0] = cents;
    Some(TuningCorrection { fine_cents: cents, pot_cents: pots, ..Default::default() })
}

/// A tuning measured now, each panel [`sharp`].
fn measured(app: &App, cents: f32) {
    app.engine().record_session_tuning([sharp(cents); 3], Instant::now(), None);
}

/// Whether a tool did it, and its answer.
fn answer(r: Result<CallToolResult, ErrorData>) -> (bool, Value) {
    let r = r.unwrap();
    let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
    (r.is_error != Some(true), serde_json::from_str(&text).unwrap_or(json!(text)))
}

fn args<T: serde::de::DeserializeOwned>(v: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(v).unwrap())
}

async fn call(s: &Ps3300McpServer, v: Value) -> (bool, Value) {
    answer(s.performances(args(v)).await)
}

/// The whole of it: one app is closed, and another on another sound opens the file and speaks from
/// a key as the first did.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_kept_in_one_app_speaks_from_a_key_in_the_next() {
    let first = App::start("keep", &by_hand()).await;
    let job = first.says("Black cat").await;
    first.window.move_window_phrase(&job, serde_json::from_value(json!({ "speed": 1.4, "pitch": 0.5 })).unwrap()).unwrap();
    until("the dials are taken", || first.phrase().controls.speed == 1.4).await;
    let (sound, dials) = (first.engine().patch_under_run(), first.phrase().controls);
    assert_eq!(sound, by_hand().patch(), "the player's own sound, without what the run moves");
    assert_eq!(first.window.keep_performance("Tonight", Assigned::default(), false).unwrap(), "Tonight");

    let next = App::start("open", &plain()).await;
    first.hand_over("Tonight", &next);
    drop(first);
    assert_ne!(next.engine().live_patch(), sound);
    let look = next.window.look_at_performance("Tonight").unwrap();
    assert!(look.performance.says.contains("the black cat slept on the chair"), "{}", look.performance.says);
    let opened = next.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert!(opened.job_id.is_some() && !opened.missing.iter().any(|m| m.stops_it), "{opened:?}");
    until("the sentence stands ready", || next.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
    assert_eq!(next.engine().patch_under_run(), sound);
    assert_eq!(next.phrase().controls, dials);
    until("it is shut before a key", || next.volumes() == [0; 3]).await;
    let from = next.synth.received().len();
    next.synth.play_key(64, true);
    until("LEFT opens on its own key", || next.volumes()[0] > 0).await;
    until("CENTER has the key", || next.synth.received_since(from).iter().any(|m| m[..2] == [0x91, 64] && m[2] > 0)).await;
    next.synth.play_key(64, false);
    until("it is shut", || next.volumes() == [0; 3]).await;
    next.silent(&opened.job_id.unwrap()).await;
    assert_eq!(next.engine().live_patch(), sound, "the sound stays once the sentence is stopped");
    assert_eq!(next.engine().write(|s| s.undo()).as_deref(), Some("Performance: Tonight"));
    assert_eq!(next.engine().live_patch(), plain().patch(), "one Undo brings back the sound from before Open");
}

/// Opening is one undo step, whatever its run lays on the sound and takes off again: a sentence its own
/// patch, Sing its setup and its detuned pots. It is one too where the kept sound stood there already.
#[tokio::test(flavor = "multi_thread")]
async fn one_undo_takes_back_an_opening() {
    let sing = ps3300_core::policy::stage_mode("sing", 0.0, ps3300_core::settings::Singing::default()).unwrap();
    let plays = [("Cat", Some(said("Black cat"))), ("Song", Some(Policy::new(sing).unwrap())), ("Sound", None)];
    let kept = by_hand().patch();
    for (law, pot_law) in [("curve", InUse::CURVE), ("table", table())] {
        let app = App::with(&format!("one-undo-{law}"), &plain(), |c| c.pot_law = pot_law).await;
        let _mic = Fed::new(app.window.hub(), Role::Mic);
        for (name, policy) in &plays {
            let performance = Performance::new(kept.clone(), policy.as_ref(), MadeOn::default());
            app.window.performance_store().unwrap().keep(name, &performance).unwrap();
            for before in [plain().patch(), kept.clone()] {
                let case = format!("{name} over {}, {law}", if before == kept { "the same sound" } else { "another" });
                app.engine().write(|s| s.load_patch("Load preset: before", before.clone()));
                let steps = app.engine().read(|s| s.history.len().0);
                let opened = app.window.open_performance(name, Tuning::AsSaved, Duration::ZERO).unwrap();
                if let Some(job) = &opened.job_id {
                    until("it runs", || app.engine().policy_status().is_some()).await;
                    app.silent(job).await;
                }
                assert_eq!(app.engine().live_patch(), kept, "{case}: the sound it opened stays");
                assert_eq!(app.engine().write(|s| s.undo()), Some(format!("Performance: {name}")), "{case}");
                assert_eq!(app.engine().live_patch(), before, "{case}: the sound from before Open is back");
                assert_eq!(app.engine().read(|s| s.history.len().0), steps, "{case}: nothing else was taken back");
            }
        }
    }
}

/// A knob turned on the synth under a sentence is in what is kept, and so are the four dials: the next
/// app plays the sentence as the hand made it, with no knob turned there.
#[tokio::test(flavor = "multi_thread")]
async fn a_knob_turned_under_a_sentence_is_kept_with_it() {
    let first = App::start("turned-keep", &by_hand()).await;
    let job = first.says("Black cat").await;
    first.window.move_window_phrase(&job, serde_json::from_value(json!({ "pitch": 0.5 })).unwrap()).unwrap();
    first.synth.play_key(60, true);
    until("LEFT opens", || first.volumes()[0] > 0).await;
    for v in 60..=100 {
        first.synth.send_cc(0, panel::RESO_1, v);
        tokio::time::sleep(Duration::from_millis(12)).await;
    }
    // 100 of 127 on a dial of 0 to 10.
    until("the sentence has the knob", || first.phrase().turned.iter().any(|t| t.left_at == 7.9)).await;
    first.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    first.window.keep_performance("The sound", Assigned::default(), true).unwrap();
    assert_eq!(first.window.look_at_performance("The sound").unwrap().performance.patch, by_hand().patch(), "no turn is in the player's own sound");

    let next = App::start("turned-open", &plain()).await;
    first.hand_over("Tonight", &next);
    drop(first);
    let opened = next.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap();
    until("the sentence stands ready", || next.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
    let ready = next.phrase();
    assert_eq!((ready.name.as_str(), ready.controls.pitch, ready.turned.len()), ("Black cat by hand", 0.5, 0));
    let from = next.synth.received().len();
    next.synth.play_key(60, true);
    until("it is said", || next.phrase().playing).await;
    until("it is over", || !next.phrase().playing).await;
    let highest = next.synth.received_since(from).iter().filter(|m| m[..2] == [0xB0, panel::RESO_1]).map(|m| m[2]).max();
    let table = own("Black cat").file().frames.left.bands.iter().flatten().map(|b| b[0]).max().unwrap();
    assert!(highest > Some(table + 20), "the table it was made from goes to {table}: {highest:?}");
    next.synth.play_key(60, false);
    next.silent(&opened.job_id.unwrap()).await;
}

/// Stop, then Keep: the sentence that was heard is still what is kept, with its last dials.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_stopped_a_moment_ago_is_kept() {
    let app = App::start("stopped", &plain()).await;
    assert_eq!(app.window.played_last(), None);
    app.window.keep_performance("A sound", Assigned::default(), false).unwrap();
    assert!(app.window.look_at_performance("A sound").unwrap().performance.policy.is_none());
    let job = app.says("Wash the cup").await;
    app.window.move_window_phrase(&job, serde_json::from_value(json!({ "say": true, "breath_db": 3.0 })).unwrap()).unwrap();
    until("it speaks", || app.phrase().playing).await;
    assert!(app.window.played_last().unwrap().plays);
    app.silent(&job).await;
    let last = PlayedLast { says: "wash the cup before lunch".into(), plays: false, temporary: None };
    assert_eq!(app.window.played_last(), Some(last));
    app.window.keep_performance("Cup", Assigned::default(), false).unwrap();
    let kept = app.window.look_at_performance("Cup").unwrap().performance;
    let set = kept.policy.as_ref().unwrap().phrase.as_ref().unwrap().set;
    assert_eq!((set.breath_db, set.say), (Some(3.0), false), "opened, it waits for a key");
    app.window.keep_performance("Cup sound", Assigned::default(), true).unwrap();
    assert!(app.window.look_at_performance("Cup sound").unwrap().performance.policy.is_none());
}

/// Under a measured table the pots go back at the 10 bits they stood at, which no CC can send, and
/// FINE at its nearest 7-bit step.
#[tokio::test(flavor = "multi_thread")]
async fn the_pots_go_back_between_their_seven_bit_steps() {
    let (e, fine) = (panel::TEMPERAMENT[4], panel::SG_FINE);
    let first = App::with("pots-keep", &by_hand(), |c| c.pot_law = table()).await;
    first.window.keep_performance("Pots", Assigned::default(), false).unwrap();
    let next = App::with("pots-open", &plain(), |c| c.pot_law = table()).await;
    first.hand_over("Pots", &next);
    let opened = next.window.open_performance("Pots", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert_eq!((opened.job_id, opened.warnings), (None, vec![]));
    until("the pot is back", || next.synth.edit_buffer().unwrap().ten_bit(CcTarget::Panel(2), e) == Some(515)).await;
    let (now, was) = (next.synth.edit_buffer().unwrap(), by_hand());
    assert_eq!(now.cc(CcTarget::Panel(0), fine), was.cc(CcTarget::Panel(0), fine));
    assert_eq!(next.engine().live_patch(), was.patch());
}

/// Where it cannot play it says why and what to do, and the synth is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn on_one_channel_it_is_refused_and_nothing_changes() {
    let first = App::start("two-keep", &by_hand()).await;
    let job = first.says("Black cat").await;
    first.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    first.silent(&job).await;
    let one = App::on("two-open", FakeSynth::new(), |c| c.layout = WireLayout { global_channel: 0, multi_channel: false });
    until("the app is connected", || one.engine().status().connection.is_connected()).await;
    first.hand_over("Tonight", &one);
    let sound = one.engine().live_patch();
    let no = one.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap_err();
    assert!(no.contains("plays all three as one") && no.contains("PROG 11"), "{no}");
    assert_eq!((one.engine().live_patch(), one.engine().policy_status().is_none()), (sound, true));
    // While something else runs, nothing of it is laid.
    let other = first.says("Fresh bread").await;
    let steps = first.engine().read(|s| s.history.len());
    let busy = first.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap_err();
    assert!(busy.contains("one runs at a time") || busy.contains("one job runs at a time"), "{busy}");
    assert_eq!(first.engine().read(|s| s.history.len()), steps, "nothing was laid");
    first.silent(&other).await;
    // Only the window's own session plays until it is stopped. For another, no time is no run.
    let none = first.window.new_session().open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap_err();
    assert!(none.contains("0 s"), "{none}");
    assert_eq!(first.engine().read(|s| s.history.len()), steps, "nothing was laid for it");
    let gone = first.window.open_performance("../Tonight", Tuning::AsSaved, Duration::ZERO).unwrap_err();
    assert!(!gone.is_empty());
}

/// Fitted to a tuning measured since, the knobs go where the keys sound what they did.
#[tokio::test(flavor = "multi_thread")]
async fn fitted_the_knobs_follow_the_tuning_of_the_day() {
    let app = App::with("fit", &plain(), |c| c.pot_law = InUse::CURVE).await;
    measured(&app, 2.0);
    app.window.keep_performance("Then", Assigned::default(), false).unwrap();
    assert_eq!(app.window.look_at_performance("Then").unwrap().apart_cents(), None, "the tuning is the same");
    measured(&app, 12.0);
    let look = app.window.look_at_performance("Then").unwrap();
    let apart = look.apart_cents().unwrap();
    assert!((18.0..=22.0).contains(&apart), "C is off by FINE's 10 cents and its own pot's 10: {apart}");
    let as_saved = app.engine().live_patch();
    app.window.open_performance("Then", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert_eq!(app.engine().live_patch(), as_saved);
    let opened = app.window.open_performance("Then", Tuning::Fitted, Duration::ZERO).unwrap();
    assert!(!opened.missing.iter().any(|m| m.about == About::Tuning), "{:?}", opened.missing);
    let fine = |p: &HardwarePatch| p.get(CcTarget::Panel(0), panel::SG_FINE);
    assert_ne!(fine(&app.engine().live_patch()), fine(&as_saved));
}

/// A sentence sets FINE itself, so a fit reaches it in the cents it adds to the keys. As saved it adds what it
/// did then, whatever the calibration is by now.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_opens_at_the_pitch_it_was_kept_at() {
    let app = App::with("fit-sentence", &plain(), |c| c.pot_law = InUse::CURVE).await;
    measured(&app, 2.0);
    let job = app.holds_its_key().await;
    let was = app.tuned_on_a_c().await;
    assert!(was[0] > 2.0, "the calibration put its key in tune: {was:?}");
    app.window.keep_performance("Then", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    // The file of notes has the same on its own key.
    let midi = std::fs::read(app.window.export_performance("Then").unwrap().midi.unwrap()).unwrap();
    let tracks = smf::parse(&midi).unwrap().tracks;
    let fine = tracks.iter().find(|t| t.name == "LEFT").unwrap().controls.iter().rfind(|c| c.cc == panel::SG_FINE).unwrap();
    assert!(cc_to_bipolar(fine.value, 100.0) > 2.0, "{fine:?}");
    measured(&app, 12.0);
    for (tuning, higher, within) in [(Tuning::AsSaved, 0.0, 0.01), (Tuning::Fitted, 10.0, 1.6)] {
        let opened = app.window.open_performance("Then", tuning, Duration::ZERO).unwrap();
        let now = app.tuned_on_a_c().await;
        for p in 0..2 {
            let went = now[p] - was[p];
            assert!((went - higher).abs() < within, "{tuning:?}: {} went {went:.1} cents for {higher}", PANELS[p]);
        }
        app.silent(&opened.job_id.unwrap()).await;
    }
}

/// A sentence kept with no calibration to go by has no cents of its own in its file. Once there is one it is
/// put in tune as a sentence started by itself is, opened as saved and fitted alike. Until then it plays as
/// it was kept, and a fit reaches it by what FINE has moved. Seen failing with the opening handing over what
/// the file holds, which is nothing, and with a fit never handed over.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_kept_without_a_calibration_goes_by_today_s() {
    let app = App::with("tuned-later", &plain(), |c| c.pot_law = InUse::CURVE).await;
    // With RIGHT not measured there is nothing to put a sentence in tune by, and LEFT and CENTER can be fitted.
    let without_right = |cents: f32| app.engine().record_session_tuning([sharp(cents), sharp(cents), None], Instant::now(), None);
    without_right(2.0);
    let job = app.holds_its_key().await;
    let was = app.tuned_on_a_c().await;
    app.window.keep_performance("Then", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    // What the panels add to the key, whether that is by a calibration, and the cents the run was handed.
    let opened = async |tuning: Tuning| {
        let opened = app.window.open_performance("Then", tuning, Duration::ZERO).unwrap();
        let (adds, in_tune) = (app.tuned_on_a_c().await, app.phrase().in_tune);
        let handed = app.window.performance_now(Assigned::default(), false).unwrap().made_on.sentence.fine_cents;
        app.silent(&opened.job_id.unwrap()).await;
        (adds, in_tune, handed)
    };
    without_right(12.0);
    assert_eq!(opened(Tuning::AsSaved).await, (was, false, [0.0; 3]));
    let (fitted, in_tune, handed) = opened(Tuning::Fitted).await;
    assert!(!in_tune && handed[2] == 0.0 && (0..2).all(|p| (handed[p] - 10.0).abs() < 1.6), "{handed:?}");
    assert!((0..2).all(|p| (fitted[p] - was[p] - 10.0).abs() < 1.6), "{fitted:?} from {was:?}");

    measured(&app, 12.0);
    for tuning in [Tuning::AsSaved, Tuning::Fitted] {
        let (adds, in_tune, _) = opened(tuning).await;
        // The opened sound is on the synth still, and a fitted one has its pots elsewhere.
        let pot = |p: u8| cc_to_bipolar(app.engine().live_patch().get(CcTarget::Panel(p), panel::TEMPERAMENT[0]), 100.0);
        let off = [0, 1].map(|p| adds[usize::from(p)] + pot_sounds(PotLaw::Curve, pot(p), 0, sharp(12.0).as_ref()) - 12.0);
        assert!(in_tune && off.iter().all(|cents| cents.abs() < 1.0), "{tuning:?}: LEFT and CENTER sound {off:.1?} cents from their C, in tune {in_tune}");
    }
}

/// A pot turned under a sentence was heard on it. One turned once it was over was not, and the sentence is
/// kept at the pitch it had, on the pots as they stand by then.
#[tokio::test(flavor = "multi_thread")]
async fn a_pot_turned_after_a_sentence_was_not_heard_on_it() {
    for under_it in [true, false] {
        let app = App::with(&format!("pot-{under_it}"), &plain(), |c| c.pot_law = InUse::CURVE).await;
        measured(&app, 2.0);
        let job = app.holds_its_key().await;
        let was = app.tuned_on_a_c().await;
        let turn = || app.engine().write(|s| s.edit("a hand on CENTER's C", |p| p.set(CcTarget::Panel(1), panel::TEMPERAMENT[0], 80)));
        if under_it {
            turn();
        }
        app.silent(&job).await;
        if !under_it {
            turn();
        }
        app.window.keep_performance("Then", Assigned::default(), false).unwrap();
        let opened = app.window.open_performance("Then", Tuning::AsSaved, Duration::ZERO).unwrap();
        let now = app.tuned_on_a_c().await;
        app.silent(&opened.job_id.unwrap()).await;
        let sounds = |pot: f32| pot_sounds(PotLaw::Curve, pot, 0, None);
        let turned = sounds(cc_to_bipolar(80, 100.0)) - sounds(0.0);
        assert!(turned > 15.0);
        for (p, want) in [0.0, if under_it { 0.0 } else { -turned }].into_iter().enumerate() {
            let went = now[p] - was[p];
            assert!((went - want).abs() < 1.6, "turned under it {under_it}: {} went {went:.1} cents for {want:.1}", PANELS[p]);
        }
    }
}

/// The MIDI file holds the sound, one key and what the run sends, and the text says the rest.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_holds_the_run_and_says_how_to_set_the_synth() {
    let app = App::start("export", &by_hand()).await;
    let job = app.says("Black cat").await;
    app.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    let out = app.window.export_performance("Tonight").unwrap();
    let folder = app.dir.join("performances");
    let midi = out.midi.unwrap();
    assert_eq!((midi.parent(), out.settings.parent(), out.no_midi), (Some(folder.as_path()), Some(folder.as_path()), None));
    let smf = smf::parse(&std::fs::read(&midi).unwrap()).unwrap();
    let track = |name: &str| smf.tracks.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no {name} track"));
    let clock = track("MIXER").controls.iter().find(|c| c.cc == mixer::SH_CLOCK).unwrap();
    assert_eq!((clock.time_s, clock.value, clock.channel), (0.0, 77, 0), "the player's own sound comes first");
    let key = own("Black cat").home_key();
    for (name, channel) in [("LEFT", 0), ("CENTER", 1)] {
        let n = &track(name).notes[0];
        assert_eq!((n.key, n.channel), (key, channel), "{name}");
        assert!((0.45..0.6).contains(&n.start_s), "{name} starts at {}", n.start_s);
    }
    let volume = track("MIXER").controls.iter().filter(|c| c.cc == mixer::CH1_VOLUME);
    assert!(volume.map(|c| c.value).max().unwrap() > 0, "it sounds");
    assert!((smf.duration_s() - (out.seconds - 0.6)).abs() < 0.1, "{} of {}", smf.duration_s(), out.seconds);
    let text = std::fs::read_to_string(&out.settings).unwrap();
    let on_key = format!("{} (MIDI key {key})", crate::voice_map::note_name(key.into()));
    for said in ["the black cat slept on the chair", "LEFT is 1, CENTER 2, RIGHT 3", "Patch cords", "Tonight (export).mid", &on_key, "There is no sound file"] {
        assert!(text.contains(said), "{said} is not in\n{text}");
    }
    // A second export writes beside the first.
    let again = app.window.export_performance("Tonight").unwrap();
    assert_ne!(again.midi.unwrap(), midi);
    // The performance is still the only one listed.
    assert_eq!(app.window.performance_store().unwrap().listed().len(), 1);
}

/// The text gives every control as the synth's own dial reads, under the section it is printed in, and
/// says what the dials read. A knob in the middle reads 5.0 and not 0.503.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_gives_the_dials_as_they_read() {
    let mut patch = HardwarePatch::default();
    patch.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 64);
    patch.set(CcTarget::Panel(1), panel::SG_COARSE, 127);
    let app = App::start("dials", &ProgramImage::from_patch(&patch)).await;
    app.window.keep_performance("Half", Assigned::default(), true).unwrap();
    let text = std::fs::read_to_string(app.window.export_performance("Half").unwrap().settings).unwrap();
    let from = |title: &str| text.split_once(&format!("\n{title}\n")).unwrap_or_else(|| panic!("no {title} in\n{text}")).1;
    let center = from("CENTER").split("\nRIGHT\n").next().unwrap();
    assert!(center.contains("  DYNAMIC LP FILTERS: CUTOFF 5.0, PEAK "), "{center}");
    assert!(center.contains("COARSE +5.0 (7.0 semitones)") && center.contains("FINE +0.0 (0.0 cents)"), "{center}");
    assert!(center.contains("  TEMPERAMENT ADJUST: C +0.0, C# +0.0"), "{center}");
    assert!(from("MIXER").contains("  SIGNAL MIXER: CH1 on, "), "{text}");
    assert!(text.contains("Dials read 0 to 10, or -5 to +5") && !text.contains("0.503"), "{text}");
    // Every control there is, each once.
    let controls = |on: CcTarget, fields: &[ps3300_core::semantic::FieldInfo]| fields.iter().flat_map(|f| f.cc).filter(|&&cc| Part::of(on, cc).is_some()).count();
    let given = text.split_once("0 is in the middle.\n").unwrap().1.lines().filter(|l| l.starts_with("  ")).map(|l| l.split(", ").count()).sum::<usize>();
    assert_eq!(given, 3 * controls(CcTarget::Panel(0), PANEL_FIELDS) + controls(CcTarget::Mixer, MIXER_FIELDS));
}

/// The key is held until the movement beside the sentence is over too: Rising hum lasts 2.58 s, more
/// than the sentence at twice its speed. A sound with no sentence goes on for as long as its key is
/// down, so a movement over sooner than the usual hold does not cut it short.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_holds_its_key_for_the_whole_movement() {
    let app = App::start("movement", &plain()).await;
    let policy = json!({ "name": "hum", "phrase": { "name": "Black cat", "set": { "speed": 2.0 } }, "gesture": { "expression": "Rising hum" } });
    let policy = Policy::from_json(&policy).unwrap();
    let (says, moves) = (policy.performed_phrase().unwrap().seconds() / 2.0, policy.performed_expression().unwrap().seconds());
    assert!(says < 2.5 && moves > 2.5, "{says} s and {moves} s");
    let job = app.window.start_window_policy(policy, None::<Duration>).unwrap();
    until("it runs", || app.engine().policy_status().is_some()).await;
    app.window.keep_performance("Hum", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    let out = app.window.export_performance("Hum").unwrap();
    let smf = smf::parse(&std::fs::read(out.midi.unwrap()).unwrap()).unwrap();
    let held_to = smf.duration_s() - LEAD as f64 / TICK_HZ;
    assert!(held_to >= moves - 0.02, "the key comes up {held_to} s after the press");

    for (speed, held) in [(2.0, HOLD as f64 / TICK_HZ), (0.5, moves / 0.5)] {
        let policy = Policy::from_json(&json!({ "name": "hum", "gesture": { "expression": "Rising hum", "speed": speed } })).unwrap();
        let alone = Performance::new(HardwarePatch::default(), Some(&policy), MadeOn::default());
        let name = app.window.performance_store().unwrap().keep("Alone", &alone).unwrap();
        let out = app.window.export_performance(&name).unwrap();
        let smf = smf::parse(&std::fs::read(out.midi.unwrap()).unwrap()).unwrap();
        let down = smf.tracks.iter().find(|t| t.name == "LEFT").unwrap().notes[0].duration_s();
        assert!((down - held).abs() < 0.02, "alone at speed {speed} the key is down for {down} s, not {held}");
    }
}

/// The words of Vocoder are the computer's, and Record writes them apart from the synth.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_says_whose_words_a_vocoder_s_are() {
    let app = App::start("vocoder", &plain()).await;
    let spec = ps3300_core::policy::stage_mode("vocoder", 0.0, ps3300_core::settings::Singing::default()).unwrap();
    let store = app.window.performance_store().unwrap();
    store.keep("Vox", &Performance::new(HardwarePatch::default(), Some(&Policy::new(spec).unwrap()), MadeOn::default())).unwrap();
    let text = std::fs::read_to_string(app.window.export_performance("Vox").unwrap().settings).unwrap();
    assert!(text.contains("the words, which the computer makes, go to a file of their own, vocoder.wav"), "{text}");
}

/// The file's control changes are for a channel a panel, whatever mode the performance was kept in.
#[tokio::test(flavor = "multi_thread")]
async fn an_export_kept_on_one_channel_says_the_midi_file_needs_three() {
    let app = App::on("export-one", FakeSynth::new(), |c| c.layout = WireLayout { global_channel: 0, multi_channel: false });
    until("the app is connected", || app.engine().status().connection.is_connected()).await;
    app.window.keep_performance("One", Assigned::default(), false).unwrap();
    let text = std::fs::read_to_string(app.window.export_performance("One").unwrap().settings).unwrap();
    assert!(text.contains("1. MIDI mode: one MIDI channel for all three panels") && text.contains("needs another MIDI mode than the one in step 1"), "{text}");
}

/// What cannot start here is refused by the question the window asks first, whatever else plays.
#[tokio::test(flavor = "multi_thread")]
async fn it_is_asked_first_whether_it_could_open() {
    let app = App::start("could", &plain()).await;
    let job = app.says("Black cat").await;
    app.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    assert!(app.window.could_open_performance("Tonight").is_ok(), "what plays now is no reason");
    assert!(app.window.synth_is_free().is_err());
    app.silent(&job).await;
    assert_eq!(app.window.synth_is_free(), Ok(()));
    app.engine().write(|s| s.limiter.speaker_saver = false);
    let no = app.window.could_open_performance("Tonight").unwrap_err();
    assert!(no.why.contains("speaker saver is off") && !no.mute_call, "{no:?}");
}

/// With Call open nobody has a sentence said into it: not by Open, its question or its dry run, not by
/// a start in the window, an agent's run_policy or a swap to one. The sound alone opens.
#[tokio::test(flavor = "multi_thread")]
async fn no_sentence_starts_into_an_open_call() {
    let app = App::start("call", &plain()).await;
    let job = app.says("Black cat").await;
    app.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    app.window.keep_performance("Sound", Assigned::default(), true).unwrap();
    app.silent(&job).await;
    app.window.hub().set_call_private(false);
    let steps = app.engine().read(|s| s.history.len());
    // The ways that did not refuse for Call. What such a way began is ended.
    let mut into_the_call = Vec::new();
    let mut tried = async |how: &'static str, no: Option<String>| {
        if !no.is_some_and(|no| no.contains("Mute Call first, so that nobody on a call hears this")) {
            into_the_call.push(how);
            let _ = app.engine().panic_confirmed(Duration::from_secs(2));
            until("what it began is over", || app.window.synth_is_free().is_ok()).await;
        }
    };
    let (a, words) = (app.agent(), |v: &Value| v.as_str().map(str::to_owned));
    let no = app.window.could_open_performance("Tonight").err();
    assert!(no.as_ref().is_none_or(|no| no.mute_call), "one press is all it takes");
    tried("the question before Open", no.map(|no| no.why)).await;
    tried("Open", app.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).err()).await;
    tried("a start in the window", app.window.start_window_policy(said("Black cat"), None::<Duration>).err()).await;
    let origin = (app.engine().route_generation(), app.engine().panic_count());
    tried("the Stage switch", app.window.start_stage_policy(said("Black cat"), origin, false).err()).await;
    let dry = call(&a, json!({ "action": "open", "name": "Tonight", "dry_run": true })).await.1;
    tried("the tool's dry run", words(&dry["refused"])).await;
    tried("the tool's open", words(&call(&a, json!({ "action": "open", "name": "Tonight" })).await.1)).await;
    let sentence = json!({ "name": "said", "phrase": { "name": "Black cat" } });
    tried("run_policy", words(&answer(a.run_policy(args(json!({ "policy": sentence }))).await).1)).await;
    // Nor by way of a run that says none.
    for by_tool in [true, false] {
        let chirp = ps3300_core::policy::stage_mode("chirp", 0.0, ps3300_core::settings::Singing::default()).unwrap();
        let id = app.window.start_window_policy(Policy::new(chirp).unwrap(), None::<Duration>).unwrap();
        until("Chirp runs", || app.engine().policy_status().is_some()).await;
        let (how, no) = if by_tool {
            ("update_policy", words(&answer(a.update_policy(args(json!({ "job_id": id, "policy": sentence }))).await).1))
        } else {
            ("a swap in the window", app.window.update_window_policy(&id, said("Black cat")).err())
        };
        tried(how, no).await;
        app.silent(&id).await;
    }
    assert_eq!(into_the_call, Vec::<&str>::new());
    assert!(app.engine().read(|s| s.history.len()) >= steps && app.engine().policy_status().is_none());
    let sound = app.window.open_performance("Sound", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert!(sound.job_id.is_none(), "the keys play it as they play any sound");
}

/// A sentence waits until the app hears the synth, as on its page. A sound alone does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_waits_until_the_synth_is_heard() {
    let app = App::start("unheard", &plain()).await;
    let job = app.says("Black cat").await;
    app.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    app.window.keep_performance("Sound", Assigned::default(), true).unwrap();
    app.silent(&job).await;
    app.window.hub().close(Role::Synth);
    let dry = call(&app.agent(), json!({ "action": "open", "name": "Tonight", "dry_run": true })).await.1;
    let no = app.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).err();
    for no in [dry["refused"].as_str(), no.as_deref()] {
        assert!(no.is_some_and(|no| no.starts_with("Choose the Synth audio input in Settings")), "{no:?}");
    }
    app.window.open_performance("Sound", Tuning::AsSaved, Duration::ZERO).unwrap();
}

/// The glide into each note is part of what was played.
#[tokio::test(flavor = "multi_thread")]
async fn the_note_swoop_is_kept_and_comes_back() {
    let swoop = NoteSwoop { semitones: 1.5, time_ms: 200, easing: Default::default() };
    let first = App::start("swoop", &plain()).await;
    first.engine().write(|s| s.note_swoop = Some(swoop));
    first.window.keep_performance("Swoop", Assigned::default(), true).unwrap();
    let next = App::start("swoop-next", &plain()).await;
    first.hand_over("Swoop", &next);
    assert_eq!(next.engine().read(|s| s.note_swoop), None);
    next.window.open_performance("Swoop", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert_eq!(next.engine().read(|s| s.note_swoop), Some(swoop));
}

/// An agent's open goes around a panel the person keeps to the last bit too: its pots stay, the other
/// panels get the file's, and the answer names what was left.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_s_open_leaves_the_pots_of_a_kept_panel() {
    let e = panel::TEMPERAMENT[4];
    let holds = |value: u16| {
        let mut image = plain();
        for p in [0, 2] {
            assert!(image.set_ten_bit(CcTarget::Panel(p), e, value));
        }
        image
    };
    let first = App::with("pins", &holds(700), |c| c.pot_law = table()).await;
    first.window.keep_performance("Tuned", Assigned::default(), true).unwrap();
    let next = App::with("pins-next", &holds(515), |c| c.pot_law = table()).await;
    first.hand_over("Tuned", &next);
    next.engine().write(|s| s.keep(Pin::Panel(2)));
    let (yes, opened) = call(&next.agent(), json!({ "action": "open", "name": "Tuned" })).await;
    assert!(yes, "{opened}");
    let pot = |p: u8| next.synth.edit_buffer().unwrap().ten_bit(CcTarget::Panel(p), e);
    until("LEFT has the file's pots", || pot(0) == Some(700)).await;
    assert_eq!(pot(2), Some(515), "RIGHT is the person's");
    let said = opened["safety_warnings"].to_string();
    assert!(said.contains("RIGHT's tuning pots stay") && !said.contains("LEFT's"), "{opened}");
}

/// The tool does what the window does, and only open needs control of the synth.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_keeps_lists_and_opens() {
    let app = App::start("agent", &by_hand()).await;
    let (a, b) = (app.agent(), app.agent());
    let (yes, saved) = call(&a, json!({ "action": "save", "name": "Mine" })).await;
    assert!(yes && saved["saved"] == "Mine", "{saved}");
    assert_eq!(call(&a, json!({ "action": "save", "name": "Mine" })).await.1["saved"], "Mine 2");
    let listed = call(&a, json!({ "action": "list" })).await.1;
    assert_eq!(listed["performances"].as_array().unwrap().len(), 2, "{listed}");
    assert!(app.engine().control_status().lease.is_none(), "none of it took control");
    let (_, dry) = call(&a, json!({ "action": "open", "name": "Mine", "dry_run": true })).await;
    assert_eq!((&dry["dry_run"], &dry["refused"]), (&json!(true), &Value::Null), "{dry}");
    let (yes, opened) = call(&a, json!({ "action": "open", "name": "Mine" })).await;
    assert!(yes && opened["job_id"].is_null() && opened["tuned"] == "as_saved", "{opened}");
    // Another session cannot open one while the first has control.
    let (yes, no) = call(&b, json!({ "action": "open", "name": "Mine" })).await;
    assert!(!yes, "{no}");
    for (bad, why) in [
        (json!({ "action": "open" }), "give name"),
        (json!({ "action": "open", "name": "Nobody" }), "Nobody"),
        (json!({ "action": "open", "name": "Mine", "duration_s": 0.2 }), "outside 1 to 600"),
        (json!({ "action": "save", "name": "a/b" }), "Nothing was saved"),
    ] {
        let (yes, no) = call(&a, bad).await;
        assert!(!yes && no.as_str().unwrap().contains(why), "{no}");
    }
}

/// A performance that does not read opens nothing, in a dry run or for real: one that was never kept, one
/// from a newer app and one with a part that is wrong. The answer says why and that nothing was opened,
/// the sound stays, and each is logged. Seen failing with the reader's words passed on as they were: the
/// first ended "None has been kept yet", and nothing was logged.
#[tokio::test]
async fn a_performance_that_does_not_read_opens_nothing_and_says_so() {
    let app = App::start("unread", &by_hand()).await;
    let (lines, _guard) = crate::test_log::capture();
    let (a, before) = (app.agent(), app.engine().live_patch());
    let opens_nothing = async |why: &str| {
        for dry_run in [true, false] {
            let (yes, no) = call(&a, json!({ "action": "open", "name": "Mine", "dry_run": dry_run })).await;
            let no = no.as_str().unwrap_or_else(|| panic!("{no}"));
            assert!(!yes && no.starts_with(why) && no.ends_with(". Nothing was opened"), "{no}");
        }
        assert_eq!(lines.with(&["WARN", "\"Mine\" not opened", why]).len(), 2, "{:#?}", lines.all());
        assert_eq!(app.engine().live_patch(), before);
    };
    opens_nothing("no performance is called \"Mine\". None has been kept yet").await;
    app.window.keep_performance("Mine", Assigned::default(), false).unwrap();
    let file = app.dir.join("performances").join(format!("Mine{EXTENSION}"));
    let mut kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    for (version, why) in [
        (2, "this performance was kept by a newer app (file version 2, and this app reads up to 1). Update the app to open it"),
        (1, "this performance cannot be read: "),
    ] {
        (kept["version"], kept["patch"]) = (json!(version), json!("in another file"));
        std::fs::write(&file, kept.to_string()).unwrap();
        opens_nothing(why).await;
    }
}

/// An agent's run of a kept sentence has a length and is charged for it.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_s_open_is_a_run_with_a_length() {
    let app = App::start("agent-run", &plain()).await;
    let job = app.says("Black cat").await;
    app.window.keep_performance("Tonight", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    let a = app.agent();
    let (yes, opened) = call(&a, json!({ "action": "open", "name": "Tonight", "duration_s": 1 })).await;
    assert!(yes && opened["job_id"].is_string(), "{opened}");
    assert_eq!(a.budget().takes_used, 1);
    until("it stands ready", || app.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
    until("its second is over", || app.engine().policy_status().is_none()).await;
}

/// The same through the tools alone: a run with a dial moved in it is saved, and the next app opens
/// it and is asked to say it.
#[tokio::test(flavor = "multi_thread")]
async fn the_tools_alone_keep_a_sentence_and_have_it_said_in_the_next() {
    let first = App::start("tools-keep", &plain()).await;
    let a = first.agent();
    let policy = json!({ "name": "recipe: Black cat", "phrase": { "name": "Black cat", "set": { "tract": 0.95, "breath_db": 3.0 } } });
    let (yes, began) = answer(a.run_policy(args(json!({ "duration_s": 30, "policy": policy }))).await);
    assert!(yes, "{began}");
    let (yes, moved) = answer(a.update_policy(args(json!({ "job_id": began["job_id"], "phrase": { "pitch": 0.4 } }))).await);
    assert!(yes, "{moved}");
    let (yes, saved) = call(&a, json!({ "action": "save", "name": "Recipe check" })).await;
    assert!(yes && saved["plays"] == "the black cat slept on the chair", "{saved}");

    let next = App::start("tools-open", &by_hand()).await;
    first.hand_over("Recipe check", &next);
    let b = next.agent();
    let (yes, opened) = call(&b, json!({ "action": "open", "name": "Recipe check", "duration_s": 30 })).await;
    assert!(yes, "{opened}");
    let (yes, asked) = answer(b.update_policy(args(json!({ "job_id": opened["job_id"], "phrase": { "say": true } }))).await);
    assert!(yes, "{asked}");
    until("it speaks", || next.engine().policy_status().and_then(|p| p.phrase).is_some_and(|p| p.playing)).await;
    let c = next.phrase().controls;
    assert_eq!((c.pitch, c.speed, c.tract, c.breath_db), (0.4, 1.0, 0.95, 3.0));
}

/// An input that hears a steady hum until the test is over.
struct Fed(Arc<AtomicBool>);

impl Fed {
    fn new(hub: &AudioHub, role: Role) -> Self {
        let (input, mut w) = HubInput::synthetic(&format!("Test {}", role.name()), 0, 16_000);
        w.push(&[0.01; 160]);
        hub.insert(role, input);
        let on = Arc::new(AtomicBool::new(true));
        let feeding = on.clone();
        std::thread::spawn(move || {
            while feeding.load(Ordering::SeqCst) {
                w.push(&[0.01; 160]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Self(on)
    }
}

impl Drop for Fed {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Analog speech holds Call shut for as long as it runs, and a file cannot ask for that. It is
/// refused in words, for an agent too and after its dials moved, and the sound alone is kept.
#[tokio::test(flavor = "multi_thread")]
async fn analog_speech_is_not_kept() {
    let app = App::start("analog", &plain()).await;
    let _mic = Fed::new(app.window.hub(), Role::Mic);
    app.window.hub().set_call_private(true);
    let speech = || {
        let spec = serde_json::from_str(include_str!("../../../ps3300-app/src/app/stage_switch/shared_voice.json")).unwrap();
        Policy::new(spec).unwrap()
    };
    let id = app.window.start_private_instrument_policy(speech()).unwrap();
    until("analog speech runs", || app.engine().policy_status().is_some()).await;
    assert!(app.window.hub().call_status().private_instrument, "Stage holds Call shut for it");
    let no = app.window.keep_performance("Speech", Assigned::default(), false).unwrap_err();
    assert!(no.contains("Analog speech is temporary") && no.contains("only the knobs and the cords"), "{no}");
    app.window.update_window_policy(&id, speech()).unwrap();
    let (yes, no) = call(&app.agent(), json!({ "action": "save", "name": "Speech" })).await;
    assert!(!yes && no.as_str().unwrap().contains("Analog speech is temporary"), "{no}");
    app.window.keep_performance("Sound", Assigned::default(), true).unwrap();
    app.silent(&id).await;
    assert!(app.window.played_last().is_none(), "nor is it kept once it is over");
    app.window.keep_performance("After", Assigned::default(), false).unwrap();
    for name in ["Sound", "After"] {
        assert!(app.window.look_at_performance(name).unwrap().performance.policy.is_none(), "{name}");
    }
}

/// Only the window's own choice makes False Witness, so what a file started would be something else.
#[tokio::test(flavor = "multi_thread")]
async fn false_witness_is_not_kept() {
    let app = App::start("witness", &plain()).await;
    let id = app.window.start_window_witness(app.engine().route_generation(), app.engine().panic_count()).unwrap();
    until("it runs", || app.engine().policy_status().is_some()).await;
    let no = app.window.keep_performance("Pair", Assigned::default(), false).unwrap_err();
    assert!(no.contains("False Witness is temporary"), "{no}");
    app.window.keep_performance("Pair", Assigned::default(), true).unwrap();
    app.silent(&id).await;
    assert!(app.window.played_last().is_none());
}

/// What played last belongs to the sound it played, also to one loaded while it ran. With another
/// sound loaded since, the sound is kept alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_that_is_over_is_not_kept_with_the_next_sound() {
    let app = App::start("next-sound", &plain()).await;
    let load = |name: &str, peak: u8| {
        let mut patch = HardwarePatch::default();
        patch.metadata.name = name.into();
        patch.set(CcTarget::Panel(0), panel::DLPF_PEAK, peak);
        app.engine().write(|s| s.load_patch(format!("Load preset: {name}"), patch));
    };
    let spec = ps3300_core::policy::stage_mode("chirp", 0.0, ps3300_core::settings::Singing::default()).unwrap();
    let id = app.window.start_window_policy(Policy::new(spec).unwrap(), None::<Duration>).unwrap();
    until("it runs", || app.engine().policy_status().is_some()).await;
    load("Glass", 40);
    app.silent(&id).await;
    app.window.keep_performance("Glass", Assigned::default(), false).unwrap();
    assert!(app.window.look_at_performance("Glass").unwrap().performance.policy.is_some(), "it played that sound");
    load("Warm pad", 20);
    assert!(app.window.played_last().is_none());
    app.window.keep_performance("Pad", Assigned::default(), false).unwrap();
    let kept = app.window.look_at_performance("Pad").unwrap().performance;
    assert_eq!((kept.says.as_str(), kept.policy.map(|p| p.name)), ("Warm pad", None), "the keys play Warm pad");

    let job = app.says("Black cat").await;
    app.silent(&job).await;
    load("Choir", 30);
    app.window.keep_performance("Choir", Assigned::default(), false).unwrap();
    let kept = app.window.look_at_performance("Choir").unwrap().performance;
    assert_eq!((kept.says.as_str(), kept.policy.map(|p| p.name)), ("Choir", None), "the keys play Choir");
}

/// Sing detunes the pots of all three panels. What is kept is where they stood before it, at 10 bits.
#[tokio::test(flavor = "multi_thread")]
async fn the_pots_are_kept_at_ten_bits_while_sing_detunes_them() {
    let mut image = plain();
    for p in 0..3 {
        for cc in panel::TEMPERAMENT {
            assert!(image.set_ten_bit(CcTarget::Panel(p), cc, 515));
        }
    }
    let app = App::with("pots-sing", &image, |c| c.pot_law = table()).await;
    let _mic = Fed::new(app.window.hub(), Role::Mic);
    let pots = |name: &str| {
        app.window.keep_performance(name, Assigned::default(), false).unwrap();
        let kept = app.window.look_at_performance(name).unwrap().performance.ten_bit;
        (0..3u8).map(|p| kept.iter().filter(|t| t.on == CcTarget::Panel(p) && panel::TEMPERAMENT.contains(&t.cc) && t.value == 515).count()).collect::<Vec<_>>()
    };
    assert_eq!(pots("Before"), [12; 3]);
    let spec = ps3300_core::policy::stage_mode("sing", 0.0, ps3300_core::settings::Singing::default()).unwrap();
    app.window.start_window_policy(Policy::new(spec).unwrap(), None::<Duration>).unwrap();
    until("the pots are detuned", || app.engine().image_on_synth().unwrap().ten_bit(CcTarget::Panel(2), panel::TEMPERAMENT[4]) != Some(515)).await;
    assert_eq!(pots("During"), [12; 3]);
}

/// A performance the person opens is their sound, with no way back to the one from before an
/// assistant began. One an assistant opens leaves the way back.
#[tokio::test(flavor = "multi_thread")]
async fn a_performance_the_person_opens_is_their_sound() {
    let app = App::start("theirs", &by_hand()).await;
    app.window.keep_performance("Tonight", Assigned::default(), true).unwrap();
    let cutoff = |s: &Ps3300McpServer, v: u8| s.edit(|s| s.edit("CUTOFF", |p| p.set(CcTarget::Panel(2), panel::DLPF_CUTOFF, v)));
    cutoff(&app.window, 90);
    let agent = app.agent();
    let yours = || agent.changes_json()["your_sound"].clone();
    agent.open_performance("Tonight", Tuning::AsSaved, Duration::from_secs(5)).unwrap();
    assert_ne!(yours(), Value::Null, "the person had another sound");
    cutoff(&agent, 9);
    app.window.open_performance("Tonight", Tuning::AsSaved, Duration::ZERO).unwrap();
    assert_eq!(yours(), Value::Null);
}

/// 1 s of a tone with a voice's partials that rises by a fourth, as a WAV.
fn a_hum(at: &Path) {
    let rate = 48_000;
    let mut turn = 0.0f32;
    let x = (0..rate).map(|i| {
        let t = i as f32 / rate as f32;
        turn += 220.0 * 2f32.powf(5.0 * t / 12.0) / rate as f32;
        let tone: f32 = (1..6).map(|n| (std::f32::consts::TAU * turn * n as f32).sin() / n as f32).sum();
        0.2 * (t * std::f32::consts::PI).sin() * tone
    });
    ps3300_audio::wav::write_mono(at, &x.collect::<Vec<_>>(), rate as u32).unwrap();
}

/// A sentence and a movement read from a recording name it in the performance that plays them, and
/// kept once more after a restart they still do. The sound beside them names none, nor does another
/// sentence, and nothing but the file says which recording it is. Seen failing with the reading of
/// either telling nobody, with an opened one forgotten, and with the sentence's recording given to
/// whatever plays.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_read_from_a_recording_names_it_when_kept() {
    let app = App::start("from-a-take", &plain()).await;
    let recording = app.dir.join("talk with Tom.wav");
    a_hum(&recording);
    let (lines, _guard) = crate::test_log::capture();
    let mut said = Vec::new();
    for ask in [json!({ "play_from_a_key": { "name": "Mine" } }), json!({ "save_expression": "My swell" })] {
        let mut ask = ask;
        ask["wav"] = json!(recording);
        let (done, answer) = answer(app.agent().voice_to_gesture(args(ask)).await);
        assert!(done, "{answer}");
        said.push(answer);
    }
    let sentence = said[0]["ways"][0]["run_policy"]["policy"].clone();
    let movement = said[1]["expression"]["next"]["policy"].clone();
    let take = |app: &App, name: &str| app.window.performance_store().unwrap().load(name).unwrap().take;
    let next = App::start("from-a-take-next", &plain()).await;
    for (name, policy, names_it) in [
        ("Sentence", sentence, true),
        ("Movement", movement, true),
        ("Cat", json!({ "name": "cat", "phrase": { "name": "Black cat" } }), false),
        ("Hum", json!({ "name": "hum", "gesture": { "expression": "Rising hum" } }), false),
    ] {
        let policy = Policy::from_json_with_files(&policy, app.window.policy_files()).unwrap();
        let job = app.window.start_window_policy(policy, None::<Duration>).unwrap();
        until("it runs", || app.engine().policy_status().is_some()).await;
        app.window.keep_performance(name, Assigned::default(), false).unwrap();
        app.window.keep_performance(&format!("{name} sound"), Assigned::default(), true).unwrap();
        said.extend(app.window.job_json(&job));
        app.silent(&job).await;
        let kept = take(&app, name);
        assert_eq!(kept.as_deref(), names_it.then_some(recording.as_path()), "{name}");
        assert_eq!(take(&app, &format!("{name} sound")), None, "{name}");

        app.hand_over(name, &next);
        let opened = next.window.open_performance(name, Tuning::AsSaved, Duration::ZERO).unwrap();
        next.window.keep_performance(&format!("{name} again"), Assigned::default(), false).unwrap();
        assert_eq!(take(&next, &format!("{name} again")), kept, "{name}");
        said.push(json!(opened));
        next.silent(&opened.job_id.unwrap()).await;
        said.push(call(&next.agent(), json!({ "action": "open", "name": name, "dry_run": true })).await.1);
        said.push(call(&next.agent(), json!({ "action": "list" })).await.1);
        let out = next.window.export_performance(name).unwrap();
        said.push(json!(std::fs::read_to_string(&out.settings).unwrap()));
        assert!(!String::from_utf8_lossy(&std::fs::read(out.midi.unwrap()).unwrap()).contains("Tom"));
    }
    std::fs::remove_file(&recording).unwrap();
    for (name, gone) in [("Sentence", 1), ("Movement", 1), ("Cat", 0)] {
        let look = next.window.look_at_performance(name).unwrap();
        assert_eq!(look.missing.iter().filter(|m| m.about == About::Recording && !m.stops_it).count(), gone, "{name}: {:?}", look.missing);
    }
    let told: Vec<&Value> = said.iter().filter(|v| v.to_string().contains("Tom")).collect();
    assert!(told.is_empty() && lines.with(&["Tom"]).is_empty(), "{told:?} {:?}", lines.with(&["Tom"]));
}

/// A sound found by a recording that is kept while a movement plays on it names the recording. Opened and
/// undone, the movement still plays, on a sound no recording made, and names none. Seen failing with the
/// recording of the file given to whatever the performance plays.
#[tokio::test(flavor = "multi_thread")]
async fn a_movement_on_a_found_sound_does_not_name_its_recording() {
    let app = App::start("found-under-a-movement", &plain()).await;
    let take = |app: &App, name: &str| app.window.performance_store().unwrap().load(name).unwrap().take;
    let before = app.engine().live_patch();
    app.engine().write(|s| s.edit("Find a Sound", |p| (0..3).for_each(|i| p.set(CcTarget::Panel(i), panel::DLPF_CUTOFF, 33))));
    let recording = app.dir.join("talk with Tom.wav");
    app.window.sound_came_from(&recording, &before);
    let hum = Policy::from_json(&json!({ "name": "hum", "gesture": { "expression": "Rising hum" } })).unwrap();
    let job = app.window.start_window_policy(hum, None::<Duration>).unwrap();
    until("it runs", || app.engine().policy_status().is_some()).await;
    app.window.keep_performance("Found", Assigned::default(), false).unwrap();
    app.silent(&job).await;
    assert_eq!(take(&app, "Found").as_ref(), Some(&recording));

    let next = App::start("found-under-a-movement-next", &plain()).await;
    app.hand_over("Found", &next);
    next.window.open_performance("Found", Tuning::AsSaved, Duration::ZERO).unwrap();
    next.window.keep_performance("Again", Assigned::default(), false).unwrap();
    assert_eq!(take(&next, "Again"), Some(recording));
    next.engine().write(|s| s.undo());
    next.window.keep_performance("Undone", Assigned::default(), false).unwrap();
    let undone = next.window.performance_store().unwrap().load("Undone").unwrap();
    assert!(undone.policy.is_some(), "the movement is kept with it");
    assert_eq!(undone.take, None);
}

#[test]
fn a_date_reads_as_the_calendar_has_it() {
    for (unix_s, text) in [
        (0, "1970-01-01 00:00 UTC"),
        (951_782_400, "2000-02-29 00:00 UTC"),
        (951_868_800, "2000-03-01 00:00 UTC"),
        (1_798_675_199, "2026-12-30 23:59 UTC"),
        (4_102_444_800, "2100-01-01 00:00 UTC"),
    ] {
        assert_eq!(day_and_time(unix_s), text);
    }
}
