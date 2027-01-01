use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use eframe::egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::{AudioHub, Role as Input};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::codec::cc_to_bipolar;
use ps3300_core::expression::Lanes;
use ps3300_core::hardware::CcTarget;
use ps3300_core::preset::PresetLibrary;
use ps3300_core::settings::Singing;
use ps3300_mcp::Ps3300McpServer;
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::stage::tests::window::{Dir, Ends, Mic, feed, wait_until, window};

const PATIENCE_MS: u64 = 20_000;
const SETTLE: usize = 6;

fn kept(name: &str) -> Expression {
    Expression::clone(&expression::find(name, None).unwrap())
}

/// A place on a strip reads back as the time and value it was put at, and every value of the app's own
/// movements is on the scale of its strip. Seen failing with a loudness scale that ends at 12 dB.
#[test]
fn a_strip_shows_every_value_and_reads_back_the_place() {
    for (name, lanes) in [("Rising hum", &LINES[..]), ("Breathe", &LINES[..2])] {
        let e = kept(name);
        for &lane in lanes {
            let line = e.line(lane).unwrap();
            let strip = Strip { rect: Rect::from_min_size(Pos2::new(40.0, 10.0), Vec2::new(500.0, 60.0)), seconds: e.seconds(), scale: scale(lane, line) };
            let [lo, hi] = strip.scale;
            for (i, &v) in line.iter().enumerate() {
                let silent = lane == Lane::Accent && v <= SILENT_DB;
                assert!(silent || (lo..=hi).contains(&v), "{name} {lane:?}: {v} is off {lo} to {hi}");
                let at = Pos2::new(strip.x(i as f64 * e.frame_s), strip.y(v));
                assert!(strip.rect.contains(at));
                assert_eq!(e.nearest(lane, strip.time(at.x)), Some(i), "{name} {lane:?}");
                // To a quarter of a point on the screen.
                assert!(silent || (strip.value(at.y) - v).abs() < (hi - lo) / 200.0);
            }
        }
    }
    // Past the end of what a movement holds there is nothing to draw on.
    assert_eq!(scale(Lane::Pitch, &[24.0, -24.0]), [-24.0, 24.0]);
    assert_eq!(scale(Lane::Accent, &[-59.0]), [SILENT_DB, 0.0]);
}

/// With less than all of the depth it says what is heard too. Seen failing with only the drawn value.
#[test]
fn a_value_is_said_in_words_with_its_unit_and_what_is_heard_of_it() {
    let said = [
        (Lane::Accent, 0.0, "as loud as the sound is", ""),
        (Lane::Accent, -9.6, "9.6 dB softer than the sound", " (3.8 at 40%)"),
        (Lane::Accent, -60.0, "silent", " (24.0 dB softer at 40%)"),
        (Lane::Brightness, 0.0, "as bright as the sound is", ""),
        (Lane::Brightness, 0.31, "0.31 octaves brighter than the sound", " (0.12 at 40%)"),
        (Lane::Brightness, -0.44, "0.44 octaves darker than the sound", " (0.18 at 40%)"),
        (Lane::Pitch, 7.0, "7.00 semitones above the key", " (2.80 at 40%)"),
        (Lane::Pitch, -0.5, "0.50 semitones below the key", " (0.20 at 40%)"),
        (Lane::Pitch, 0.0, "on the key", ""),
    ];
    for (lane, v, words, heard) in said {
        assert_eq!(in_words(lane, v, 100), words);
        assert_eq!(in_words(lane, v, 40), format!("{words}{heard}"));
    }
}

#[test]
fn a_new_name_is_one_nothing_has() {
    let taken: Vec<String> = ["Rising hum", "Rising hum 2", "rising HUM 3", "7"].map(String::from).into();
    assert_eq!(next_free("Rising hum", &taken), "Rising hum 4");
    assert_eq!(next_free("Rising hum 2", &taken), "Rising hum 4");
    assert_eq!(next_free("7", &taken), "7 2");
    assert!(next_free(&"x".repeat(40), &taken).len() <= NAME_MAX);
}

/// The window over a synth that holds a sound of its own, open at Movement.
struct Page {
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    synth: FakeSynth,
    home: ProgramImage,
    _ends: Ends,
    _return: Mic,
    dir: Dir,
}

/// The runtime of the window waits for a run with no length, so one still going ends before it.
impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.engine.panic_confirmed(Duration::from_secs(2));
    }
}

impl Page {
    fn open(tag: &str) -> Self {
        // A low-pass with room to open and close, and FINE and COARSE in the middle.
        let mut patch = HardwarePatch::default();
        for p in 0..3 {
            patch.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 70);
        }
        let home = ProgramImage::from_patch(&patch);
        let dir = Dir::new(&format!("movement-{tag}"));
        let synth = FakeSynth::with_panel_response(home.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let heard = feed(&hub, Input::Synth, vec![0.03125; 480], 48_000, Arc::new(AtomicBool::new(true)));
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub).window_session();
        let mut h = window(engine.clone(), Some(server), &dir);
        let ends = Ends(engine.clone());
        assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), PATIENCE_MS));
        h.run_steps(SETTLE);
        let mut page = Self { h, engine, synth, home, _ends: ends, _return: heard, dir };
        page.press("Macros");
        page.press("Movement…");
        page
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(SETTLE);
    }

    /// As another page does it.
    fn look_at(&mut self, name: &str) {
        self.h.state_mut().open_movement(Some(name));
        self.h.run_steps(SETTLE);
    }

    fn says(&self, words: &str) -> bool {
        self.h.query_by_label_contains(words).is_some()
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + Duration::from_millis(PATIENCE_MS);
        while !done(self) {
            assert!(Instant::now() < until, "{what}: {:?}", self.h.state().stage_switch.problem());
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn shape(&self) -> Expression {
        self.h.state().movement.draft().unwrap().now().clone()
    }

    /// Where on the screen `v` of `lane` is at `at_s`.
    fn place(&self, lane: Lane, at_s: f64, v: f64) -> Pos2 {
        let e = self.shape();
        let strip = self.strip(lane, &e);
        Pos2::new(strip.x(at_s), strip.y(v))
    }

    fn strip(&self, lane: Lane, e: &Expression) -> Strip {
        let rect = self.h.get_by_label(&format!("{} over time", name_of(lane))).rect();
        Strip { rect, seconds: e.seconds(), scale: e.line(lane).map_or([0.0, 1.0], |l| scale(lane, l)) }
    }

    fn drag(&mut self, path: &[Pos2]) {
        self.h.hover_at(path[0]);
        self.h.step();
        self.h.drag_at(path[0]);
        self.h.step();
        for &p in &path[1..] {
            self.h.hover_at(p);
            self.h.step();
        }
        self.h.drop_at(path[path.len() - 1]);
        self.h.run_steps(2);
    }

    fn gesture(&self) -> serde_json::Value {
        let app = self.h.state();
        let live = app.stage_switch.run().zip(app.guard_server.as_ref()).and_then(|(id, s)| s.job_json(id));
        live.map(|mut j| j["live"]["gesture"].take()).unwrap_or_default()
    }

    /// Click the tick of `lane`.
    fn tick(&mut self, lane: Lane) {
        let tick = |n: &egui_kittest::Node<'_>| n.accesskit_node().role() == Role::CheckBox;
        // The one for dying away says how fast.
        let says = if lane == Lane::Decay { "each " } else { name_of(lane) };
        self.h.query_all_by_label_contains(says).find(tick).unwrap_or_else(|| panic!("no tick for {lane:?}")).click();
        self.h.run_steps(SETTLE);
    }

    /// Click the ticks until `parts` alone are ticked. Loudness goes first, since the tick for dying away
    /// is there once it is off.
    fn leave(&mut self, parts: &[Lane]) {
        for lane in [Lane::Accent, Lane::Decay, Lane::Rhythm, Lane::Brightness, Lane::Pitch] {
            let on = !self.h.state().movement.off.contains(&lane);
            if on != parts.contains(&lane) {
                self.tick(lane);
            }
        }
    }

    /// Click the slider Speed at `percent`.
    fn set_speed(&mut self, percent: u8) {
        let slider = |n: &egui_kittest::Node<'_>| n.accesskit_node().role() == Role::Slider;
        let r = self.h.query_all_by_label("Speed").find(slider).unwrap().rect();
        let (part, handle) = ((f32::from(percent) / 25.0).ln() / 8f32.ln(), r.height() / 2.5);
        let x = match percent {
            25 => r.left(),
            200 => r.right(),
            _ => r.left() + handle + part * (r.width() - 2.0 * handle),
        };
        self.drag(&[Pos2::new(x, r.center().y)]);
        assert_eq!(self.h.state().movement.speed, percent);
    }

    /// Hold a key until the movement has gone `to` this part of its way, and say how long that took.
    fn hold_until(&mut self, what: &str, to: impl Fn(f64) -> bool) -> Duration {
        let start = Instant::now();
        self.synth.play_key(60, true);
        self.until(what, |p| p.gesture()["moving"] == true || p.gesture()["starts"] != 0);
        self.until(what, |p| p.gesture()["place"].as_f64().is_some_and(&to));
        start.elapsed()
    }

    fn stop(&mut self) {
        self.synth.play_key(60, false);
        self.press("Stop it");
        self.until("it has stopped", |p| p.engine.policy_status().is_none());
        self.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    }

    /// Which controls were moved since the `from`th message, and how often CENTER was struck.
    fn moved(&self, from: usize) -> (Vec<&'static str>, usize) {
        let all = self.synth.received().split_off(from);
        let cc = |of: &[u8]| all.iter().any(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && of.contains(&m[1]));
        let groups = [("volume", &mixer::CH_VOLUME[..]), ("cutoff", &[panel::DLPF_CUTOFF]), ("tuning", &[panel::SG_COARSE, panel::SG_FINE])];
        let struck = all.iter().filter(|m| m.len() == 3 && m[0] == 0x91 && m[2] > 0).count();
        (groups.into_iter().filter(|(_, of)| cc(of)).map(|(name, _)| name).collect(), struck)
    }

    /// The most semitones LEFT was tuned up by since the `from`th message.
    fn bent(&self, from: usize) -> f64 {
        self.tuned(from).into_iter().fold(0.0, |top, (_, st)| top.max(st))
    }

    /// How far LEFT was tuned up since the `from`th message, semitones, and when. COARSE and FINE of one
    /// tick come one after the other, so the tuning is read where a tick's messages end.
    fn tuned(&self, from: usize) -> Vec<(Instant, f64)> {
        // From the first on, for a knob that was moved before then stands where it was left.
        let all = self.synth.received_timed();
        let (mut coarse, mut fine, mut line) = (64u8, 64u8, Vec::new());
        for (i, (at, m)) in all.iter().enumerate() {
            match m[..] {
                [0xB0, panel::SG_COARSE, v] => coarse = v,
                [0xB0, panel::SG_FINE, v] => fine = v,
                _ => {}
            }
            if i >= from && all.get(i + 1).is_none_or(|(next, _)| next.duration_since(*at) > Duration::from_millis(3)) {
                // The turns of the two knobs, as `policy/gesture.rs` has them: 7 semitones and 100 cents.
                line.push((*at, f64::from(cc_to_bipolar(coarse, 7.0)) + f64::from(cc_to_bipolar(fine, 100.0)) / 100.0));
            }
        }
        line
    }
}

fn differs(a: &Expression, b: &Expression, lane: Lane) -> Vec<usize> {
    let (a, b) = (a.line(lane).unwrap(), b.line(lane).unwrap());
    (0..a.len()).filter(|&i| a[i] != b[i]).collect()
}

/// Where the values stand far enough apart to be seen as points, a drag up on one moves it alone. A drag
/// along the strip draws what it passes, and each is one step back. Seen failing with every drag taken
/// for a drawn stretch.
#[test]
fn the_mouse_moves_a_point_and_draws_a_stretch() {
    let mut p = Page::open("mouse");
    assert_eq!(p.shape(), kept("Rising hum"));
    p.look_at("Breathe");
    let was = p.shape();
    // Up from the point at 1.25 s, then down and to the side, over the next one.
    let from = p.place(Lane::Accent, 1.25, was.level_at(1.25, false));
    let aside = p.place(Lane::Accent, 1.6, 0.0).x - from.x;
    p.drag(&[from, from - Vec2::new(0.0, 6.0), from + Vec2::new(aside, 12.0)]);
    let e = p.shape();
    assert_eq!(differs(&was, &e, Lane::Accent), [5]);
    assert!(e.lanes.level_db[5] < was.lanes.level_db[5] - 1.0, "{} from {}", e.lanes.level_db[5], was.lanes.level_db[5]);
    assert_eq!(e.lanes.brightness_oct, was.lanes.brightness_oct);

    // Along the strip, from the right to the left.
    p.look_at("Rising hum");
    p.press("Smaller pitch");
    let small = p.shape();
    let path: Vec<Pos2> = [1.6, 1.4, 1.2].map(|t| p.place(Lane::Pitch, t, 2.0)).into();
    p.drag(&path);
    let drawn = p.shape();
    let moved = differs(&small, &drawn, Lane::Pitch);
    assert_eq!((moved.first(), moved.last(), moved.len()), (Some(&60), Some(&80), 21));
    assert!(drawn.lanes.pitch_st[60..=80].iter().all(|v| (v - 2.0).abs() < 0.12), "{:?}", &drawn.lanes.pitch_st[60..=80]);
    assert_eq!((&drawn.lanes.level_db, &drawn.lanes.brightness_oct, &drawn.lanes.strikes), (&small.lanes.level_db, &small.lanes.brightness_oct, &small.lanes.strikes));

    p.press("Undo edit");
    assert_eq!(p.shape(), small);
    p.press("Undo edit");
    assert_eq!(p.shape(), kept("Rising hum"));
    p.press("Redo edit");
    p.press("Redo edit");
    assert_eq!(p.shape(), drawn);
    // Under the loudness strip is silence.
    let (at, below) = (p.place(Lane::Accent, 0.5, -20.0), p.strip(Lane::Accent, &drawn).rect.bottom() + 14.0);
    p.drag(&[at, at + Vec2::new(8.0, 0.0), Pos2::new(at.x + 12.0, below), Pos2::new(at.x + 30.0, below)]);
    assert!(p.shape().lanes.level_db[20..40].contains(&SILENT_DB));
}

/// Where a line has more values than can be seen one by one, a drag up or down bends what lies around
/// the press: one value of 20 ms would be a needle nobody hears. It bends there wherever the hand is by
/// then, and a hand that comes back leaves the line as it was. Seen failing with one value moved, with
/// the value under the hand said in place of the one it pulls, and with every hand that did not begin on
/// the line drawing.
#[test]
fn a_line_of_many_values_is_pulled_in_one_bend() {
    let mut p = Page::open("bend");
    let was = p.shape();
    // The second note stands level around 1.0 s, at value 50.
    let on = p.place(Lane::Pitch, 1.0, was.pitch_at(1.0));
    let to = |x: f32, y: f32| on + Vec2::new(x, y);
    let bend = |e: &Expression| {
        let by: Vec<f64> = e.lanes.pitch_st.iter().zip(&was.lanes.pitch_st).map(|(now, was)| (now - was).abs()).collect();
        let steepest = by.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        let moved = differs(&was, e, Lane::Pitch);
        assert!(by[50] > 1.0 && steepest < by[50] / 3.0, "a needle: {by:?}");
        assert!(moved.len() > 8 && moved[0] + moved[moved.len() - 1] == 100, "around the press: {moved:?}");
    };
    p.drag(&[on, to(0.0, -8.0), to(20.0, -20.0)]);
    bend(&p.shape());
    p.press("Undo edit");
    assert_eq!(p.shape(), was);

    // Held aside of where it was pressed, and brought back.
    p.h.drag_at(on);
    p.h.step();
    for at in [to(0.0, -8.0), to(30.0, 20.0)] {
        p.h.hover_at(at);
        p.h.run_steps(2);
    }
    bend(&p.shape());
    assert!(p.says("Pitch at 1.00 s: "));
    p.h.hover_at(on);
    p.h.step();
    p.h.drop_at(on);
    p.h.run_steps(2);
    assert_eq!(p.shape(), was);
    assert!(p.h.get_by_label("Undo edit").accesskit_node().is_disabled(), "nothing to take back");

    // From beside the line, straight up. One that turns aside there draws where it has been.
    p.drag(&[to(0.0, 30.0), to(0.0, 22.0), to(0.0, 20.0)]);
    bend(&p.shape());
    p.press("Undo edit");
    p.drag(&[to(0.0, 30.0), to(0.0, 22.0), to(20.0, 22.0), to(60.0, 22.0)]);
    let drawn = p.shape().lanes.pitch_st;
    let level = drawn[52];
    assert!(level < was.lanes.pitch_st[52] - 1.0 && drawn[50..=60].iter().all(|v| (v - level).abs() < 0.02), "{:?}", &drawn[48..64]);
    assert_eq!((drawn[49], drawn[63]), (was.lanes.pitch_st[49], was.lanes.pitch_st[63]), "only where the hand has been");
}

/// How loud a run plays each strike stands under their name: by the loudness line where there is one, by
/// the time it takes to die away where there is none, and nothing where neither says it. Seen failing
/// with that time shown wherever a movement has one.
#[test]
fn how_loud_a_strike_is_stands_under_their_name() {
    let hum = kept("Rising hum");
    let taps = Expression { name: "Taps".into(), lanes: Lanes { level_db: Vec::new(), ..hum.lanes.clone() }, ..hum };
    let bare = Expression { name: "Bare".into(), lanes: Lanes { decay_s: None, ..taps.lanes.clone() }, ..taps.clone() };
    let (_dir, mut h, _ends) = fresh("movement-how-loud", &[taps, bare]);
    let mut says = |name: &str, depth: u8| {
        h.state_mut().open_movement(Some(name));
        h.state_mut().movement.depth = depth;
        h.run_steps(SETTLE);
        ["Loudness sets how loud each is", "each dies away in 1.07 s", "each falls 24 dB in 1.07 s", "each "].map(|words| h.query_all_by_label_contains(words).count())
    };
    assert_eq!([says("Rising hum", 100), says("Rising hum", 40)], [[1, 0, 0, 1]; 2]);
    assert_eq!([says("Taps", 100), says("Taps", 40)], [[0, 1, 0, 1], [0, 0, 1, 1]]);
    assert_eq!(says("Bare", 100), [0; 4]);
}

/// A click adds a strike, a drag moves one, a click on one takes it out. Seen failing with a click that
/// only adds.
#[test]
fn the_mouse_adds_moves_and_takes_out_a_strike() {
    let mut p = Page::open("strikes");
    let at = |p: &Page, t: f64| p.place(Lane::Rhythm, t, 0.5);
    let struck = |p: &Page| p.shape().lanes.strikes;
    assert_eq!(struck(&p), [0.0, 0.72, 1.42]);
    p.drag(&[at(&p, 1.0)]);
    let added = struck(&p);
    assert!(added.len() == 4 && (added[2] - 1.0).abs() < 0.01, "{added:?}");
    p.drag(&[at(&p, 0.72), at(&p, 0.6), at(&p, 0.5)]);
    let moved = struck(&p);
    assert!(moved.len() == 4 && (moved[1] - 0.5).abs() < 0.01, "{moved:?}");
    p.drag(&[at(&p, 1.42)]);
    assert_eq!(struck(&p), moved[..3], "a click on one takes it out");
    for _ in 0..3 {
        p.press("Undo edit");
    }
    assert_eq!(p.shape(), kept("Rising hum"));
}

/// The buttons change the lane they name, and one that cannot is said in words. Seen failing with that
/// answer left standing at the next action.
#[test]
fn a_whole_lane_goes_smoother_bigger_and_smaller() {
    let mut p = Page::open("whole");
    let was = p.shape();
    p.press("Smaller pitch");
    let small = p.shape();
    assert!((small.lanes.pitch_st[102] - was.lanes.pitch_st[102] / 1.5).abs() < 0.006);
    assert_eq!(small.lanes.brightness_oct, was.lanes.brightness_oct);
    p.press("Smoother brightness");
    assert!(p.shape().lanes.brightness_oct != was.lanes.brightness_oct && p.shape().lanes.pitch_st == small.lanes.pitch_st);
    for _ in 0..4 {
        p.press("Bigger pitch");
    }
    assert!(p.says("Its pitch would go") && p.says("a movement holds 24 either way."));
    p.press("Bigger loudness");
    assert!(!p.says("Its pitch would go"), "an answer goes with the next action");
}

/// Kept under a new name, the first one stays as it was. A name in use is refused. Seen failing with the
/// change left on the first one.
#[test]
fn a_changed_movement_is_kept_under_a_new_name() {
    let mut p = Page::open("keep");
    p.press("Smaller pitch");
    let drawn = p.shape();
    p.press("Keep it");
    assert!(p.says("Kept as Rising hum 2. Rising hum is as it was."));
    let store = Store::new(p.dir.0.join("expressions"));
    assert_eq!(store.names(), ["Rising hum 2"]);
    let file = store.load("Rising hum 2").unwrap().unwrap();
    assert_eq!((file.lanes, file.made_from.as_str()), (drawn.lanes, "Rising hum, changed by hand"));
    assert_eq!(p.h.state().movement.name, "Rising hum 2");

    // The same name again.
    p.press("Bigger pitch");
    p.h.state_mut().movement.keep_as = "rising hum 2".into();
    p.press("Keep it");
    assert!(p.says("There is a movement named \"Rising hum 2\" already"), "{:?}", p.h.state().movement.said);
    assert_eq!(store.load("Rising hum 2").unwrap().unwrap().lanes, p.h.state().movement.draft().unwrap().opened().lanes);

    // Another one is looked at, and what was changed is still there after it.
    let changed = p.shape();
    p.look_at("Breathe");
    assert_eq!(p.shape(), kept("Breathe"));
    assert!(p.says("Loudness over time") && !p.says("Pitch over time") && !p.says("Strikes over time"), "only the lanes it has");
    p.look_at("Rising hum 2");
    assert_eq!(p.shape(), changed);
    p.look_at("Rising hum");
    assert_eq!(p.shape(), kept("Rising hum"));
}

/// A page that names a movement brings the window before the others, also when it stood open behind one
/// of them. Asked for with no name it shows what it showed. Seen failing with nothing to bring it
/// forward.
#[test]
fn a_page_that_opens_it_has_it_before_the_other_windows() {
    let first = |p: &Page| p.h.ctx.memory(|m| m.areas().top_layer_id(VIEW_ORDER));
    let mut p = Page::open("front");
    p.look_at("Breathe");
    let window = first(&p);
    p.press("Start here");
    p.until("another window is before it", |p| first(p) != window);
    p.h.state_mut().open_movement(None);
    p.h.run_steps(SETTLE);
    assert_eq!((first(&p), p.shape()), (window, kept("Breathe")));
    p.look_at("Rising hum");
    assert_eq!((first(&p), p.shape()), (window, kept("Rising hum")));
}

/// From the button to the synth and back: a key plays what is drawn, the depth moves it where it
/// stands, a change is heard from the top, and Stop gives the sound back. Seen failing with the run not
/// told of the depth.
#[test]
fn hear_it_plays_what_is_drawn_from_a_key_and_gives_the_sound_back() {
    let mut p = Page::open("hear");
    let was_long = p.shape().seconds();
    p.press("Smaller pitch");
    p.press("Hear it");
    p.until("it runs", |p| p.engine.policy_status().is_some_and(|s| s.name == "movement: Rising hum"));
    assert!(p.h.state().stage_switch.mode() == StageMode::Movement && !p.h.state().stage);
    p.until("it asks for a key", |p| p.says("Hold a key to hear it. The computer's A S D F play too."));
    let (from, run) = (p.synth.received().len(), p.h.state().stage_switch.run().unwrap().to_owned());
    p.synth.play_key(60, true);
    p.until("it plays", |p| p.says("It plays.") && p.gesture()["moving"] == true);
    // The line stands where the run is, and goes on with it.
    let mut line = Vec::new();
    while p.gesture()["place"].as_f64().is_some_and(|x| x < 0.8) {
        p.h.step();
        line.extend(p.h.state_mut().stage_switch.movement_at(Instant::now()));
        std::thread::sleep(Duration::from_millis(10));
    }
    let (first, last) = (line[0], line[line.len() - 1]);
    assert!(first < 0.8 && last > 1.6 && last < was_long, "from {first:.2} to {last:.2} s of {was_long:.2}");
    p.until("it has gone to its end", |p| p.gesture()["place"].as_f64().is_some_and(|x| x > 0.95));
    let top = p.bent(from);
    assert!((top - 7.31 / 1.5).abs() < 0.06, "it rose by {top:.2} semitones, and is drawn to {:.2}", 7.31 / 1.5);

    // Another depth, with the key down: the same run, not begun again.
    let starts = p.gesture()["starts"].as_u64();
    p.h.state_mut().movement.depth = 40;
    p.until("the run has the depth", |p| p.gesture()["depth"] == 0.4);
    assert_eq!((p.gesture()["starts"].as_u64(), p.h.state().stage_switch.run()), (starts, Some(run.as_str())));

    // A change, with the key down: from the top.
    let from = p.synth.received().len();
    p.h.state_mut().movement.depth = 100;
    p.press("Bigger pitch");
    p.until("it plays from the top", |p| p.gesture()["place"].as_f64().is_some_and(|x| x < 0.5));
    p.until("to its end again", |p| p.gesture()["place"].as_f64().is_some_and(|x| x > 0.95));
    let top = p.bent(from);
    assert!((top - 7.31).abs() < 0.06, "half as much again is 7.31 semitones, and it rose by {top:.2}");
    assert_eq!(p.h.state().stage_switch.run(), Some(run.as_str()));

    p.synth.play_key(60, false);
    p.press("Stop it");
    p.until("it has stopped", |p| p.engine.policy_status().is_none());
    p.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    assert!(p.synth.program_writes().is_empty());
}

/// Kept while it plays, it goes on, and the depth still moves it where it stands: the new name is no new
/// movement. The line goes on with it. Seen failing with the new name taken for another movement.
#[test]
fn a_movement_kept_while_it_plays_is_not_begun_again() {
    let mut p = Page::open("kept-while");
    // Round and round, so that it is not over before the test is.
    p.look_at("Breathe");
    p.press("Smaller loudness");
    p.press("Hear it");
    p.until("it runs", |p| p.engine.policy_status().is_some());
    p.synth.play_key(60, true);
    p.until("it is on its way", |p| p.gesture()["place"].as_f64().is_some_and(|x| x > 0.1));
    p.press("Keep it");
    assert!(p.says("Kept as Breathe 2. Breathe is as it was."), "{:?}", p.h.state().movement.said);
    p.h.state_mut().movement.depth = 40;
    p.until("the run has the depth", |p| p.gesture()["depth"] == 0.4);
    let live = p.gesture();
    assert!(live["starts"] == 1 && live["place"].as_f64().is_some_and(|x| x > 0.1), "{live}");
    assert!(p.says("It plays.") && p.h.state_mut().stage_switch.movement_at(Instant::now()).is_some());

    // Heard afresh it has the name it was kept under.
    p.press("Stop it");
    p.until("it has stopped", |p| p.engine.policy_status().is_none());
    p.press("Hear it");
    p.until("it runs again", |p| p.engine.policy_status().is_some_and(|s| s.name == "movement: Breathe 2"));
}

/// The tick at a part's name says whether it is heard. With one ticked the run moves that part's controls
/// and no other, and strikes again only for Strikes. With none it moves nothing. Where Loudness is off the
/// strikes die away by themselves, and that has a tick of its own. Seen failing with the parts not
/// given to the run.
#[test]
fn a_part_without_its_tick_moves_nothing() {
    let mut p = Page::open("parts");
    p.set_speed(200);
    p.leave(&[]);
    assert!(p.says("No part is ticked, so the sound stays as it is."));
    let heard = |p: &mut Page| {
        let from = p.synth.received().len();
        p.press("Hear it");
        p.until("it runs", |p| p.gesture()["starts"] == 0);
        p.hold_until("it has gone to its end", |x| x > 0.95);
        p.stop();
        p.moved(from)
    };
    assert_eq!(heard(&mut p), (vec![], 1), "the key itself is struck once");
    for (lane, controls, struck) in [(Lane::Rhythm, vec![], 3), (Lane::Brightness, vec!["cutoff"], 1), (Lane::Pitch, vec!["tuning"], 1), (Lane::Decay, vec!["volume"], 1), (Lane::Accent, vec!["volume"], 1)] {
        p.tick(lane);
        assert_eq!(heard(&mut p), (controls, struck), "{lane:?} alone");
        p.tick(lane);
    }
    p.tick(Lane::Accent);
    assert!(p.says("Loudness sets how loud each is") && !p.says("each dies away"), "one of the two at a time");
}

/// Loudness taken away leaves the volumes alone, whatever else is ticked: how each strike dies away is a
/// part to be ticked by hand then. With Loudness back it all is as it was. Seen failing with that part
/// left ticked as it comes into sight: the volume went up and down to silence.
#[test]
fn without_loudness_no_volume_moves() {
    let mut p = Page::open("no-loudness");
    p.set_speed(200);
    p.tick(Lane::Accent);
    assert!(p.says("each dies away in 1.07 s"));
    for others in [&[Lane::Rhythm, Lane::Brightness, Lane::Pitch][..], &[Lane::Pitch]] {
        for lane in [Lane::Rhythm, Lane::Brightness] {
            if p.h.state().movement.off.contains(&lane) == others.contains(&lane) {
                p.tick(lane);
            }
        }
        let from = p.synth.received().len();
        p.press("Hear it");
        p.until("it runs", |p| p.gesture()["starts"] == 0);
        p.hold_until("it has gone to its end", |x| x > 0.95);
        p.stop();
        let moved = p.moved(from).0;
        assert!(!moved.contains(&"volume") && moved.contains(&"tuning"), "{others:?}: {moved:?}");
    }
    for lane in [Lane::Accent, Lane::Rhythm, Lane::Brightness] {
        p.tick(lane);
    }
    assert_eq!(p.h.state().movement.off, []);
}

/// The last part taken away while it plays goes back to the sound, and no other part comes in. Another
/// one ticked then comes in by itself. Seen failing with all the parts given to a run that has none.
#[test]
fn the_last_part_taken_away_brings_no_other_in() {
    let mut p = Page::open("last-part");
    p.set_speed(50);
    p.leave(&[Lane::Brightness]);
    p.press("Hear it");
    p.until("it runs", |p| p.gesture()["starts"] == 0);
    p.hold_until("where the pitch is high", |x| x > 0.6);
    let from = p.synth.received().len();
    p.tick(Lane::Brightness);
    p.until("it is at nothing", |p| p.gesture()["depth"] == 0.0);
    p.until("the cutoff is the sound's own", |p| p.engine.live_patch() == p.home.patch());
    assert_eq!((p.moved(from).0, p.bent(from)), (vec!["cutoff"], 0.0));
    let from = p.synth.received().len();
    p.tick(Lane::Pitch);
    p.until("the pitch is where the movement stands", |p| p.bent(from) > 6.0);
    p.stop();
    assert!(!p.moved(from).0.contains(&"volume"), "{:?}", p.moved(from));
}

/// At its end with the key still down, Backwards takes it back from there. Until then the page says that it
/// has ended, and not to hold a key. Seen failing with a run that is over left where it ended, and with
/// the page not told of the end.
#[test]
fn at_its_end_backwards_takes_it_back_under_the_key() {
    let mut p = Page::open("back-from-the-end");
    p.set_speed(200);
    p.press("Hear it");
    p.until("it runs", |p| p.gesture()["starts"] == 0);
    p.until("it asks for a key", |p| p.says("Hold a key to hear it."));
    p.hold_until("it has gone to its end", |x| x >= 1.0);
    p.until("it says so", |p| p.says("It is at its end. Press a key to hear it again."));
    let from = p.synth.received().len();
    p.press("Backwards");
    p.until("it goes back", |p| p.gesture()["place"].as_f64().is_some_and(|x| x < 0.05));
    assert!(p.gesture()["starts"] == 1 && p.bent(from) > 6.0, "{} {:.2}", p.gesture(), p.bent(from));
    p.stop();
}

/// Backwards the synth is sent the pitch line's mirror, and at half speed the same line in twice the time.
/// Seen failing with the way it goes not given to the run, and with the speed not given to it.
#[test]
fn it_is_heard_backwards_and_at_half_speed() {
    let mut p = Page::open("backwards");
    let (e, near_s) = (p.shape(), 0.06);
    // How far the line the synth was sent is from the one `at` gives for a time after the key, semitones,
    // with a little room in time for a tick that comes late.
    let apart = |p: &Page, from: usize, key: Instant, at: &dyn Fn(f64) -> f64| {
        let off = |t: f64, st: f64| (-6..=6).map(|k| (at(t + f64::from(k) / 6.0 * near_s) - st).abs()).fold(f64::INFINITY, f64::min);
        let line = p.tuned(from);
        assert!(line.len() > 20, "{} places of the line were sent", line.len());
        line.iter().filter(|(t, _)| *t > key).map(|(t, st)| off(t.duration_since(key).as_secs_f64(), *st)).fold(0.0, f64::max)
    };
    let long = e.seconds();
    let heard = |p: &mut Page, end: fn(f64) -> bool| {
        p.press("Hear it");
        p.until("it runs", |p| p.gesture()["starts"] == 0);
        let (from, key) = (p.synth.received().len(), Instant::now());
        let took = p.hold_until("it has gone to its end", end).as_secs_f64();
        let ways = [apart(p, from, key, &|t| e.pitch_at(t)), apart(p, from, key, &|t| e.pitch_at((long - t).max(0.0))), apart(p, from, key, &|t| e.pitch_at(t / 2.0))];
        p.stop();
        (took, ways)
    };
    p.press("Backwards");
    let (_, [forwards, back, _]) = heard(&mut p, |x| x < 0.05);
    assert!(back < 0.4 && forwards > 3.0, "{back:.2} semitones from the mirror, {forwards:.2} from the line");
    p.press("Backwards");
    p.set_speed(50);
    let (took, [as_drawn, _, half]) = heard(&mut p, |x| x > 0.95);
    assert!(half < 0.4 && as_drawn > 3.0, "{half:.2} semitones from the line at half speed, {as_drawn:.2} from it as drawn");
    assert!(took > 2.0 * 0.95 * long - 0.05 && took < 2.0 * long + 0.6, "{took:.2} s for {long:.2} s as drawn");
}

/// While it plays each of the three is taken where it stands: the same run goes on, begun once. Seen
/// failing with the ticks, with the speed and with the way not given to the run, and with other parts begun
/// from the top.
#[test]
fn parts_speed_and_way_are_taken_while_it_plays() {
    let mut p = Page::open("while");
    p.press("Hear it");
    p.until("it runs", |p| p.gesture()["starts"] == 0);
    let run = p.h.state().stage_switch.run().unwrap().to_owned();
    // Before its pitch goes up, at 0.72 s.
    p.set_speed(50);
    p.hold_until("it is on its way", |x| x > 0.05);
    let from = p.synth.received().len();
    p.tick(Lane::Pitch);
    p.until("the run has the parts", |p| p.gesture()["takes"] == serde_json::json!(["rhythm", "accent", "brightness", "decay"]));
    assert!(p.gesture()["place"].as_f64().is_some_and(|x| x > 0.05), "{}", p.gesture());
    p.until("where the pitch was to be high", |p| p.gesture()["place"].as_f64().is_some_and(|x| x > 0.6));
    assert!(p.bent(from) < 0.01, "it rose by {:.2} semitones", p.bent(from));
    p.tick(Lane::Pitch);
    p.until("the pitch is where the movement stands", |p| p.bent(from) > 6.0);

    p.press("Backwards");
    p.until("it goes back from there", |p| p.gesture()["reverse"] == true && p.gesture()["place"].as_f64().is_some_and(|x| x < 0.5));
    p.set_speed(25);
    p.until("the run has the speed", |p| p.gesture()["speed"] == 0.25);
    let (at, was) = (Instant::now(), p.gesture()["place"].as_f64().unwrap());
    p.until("it has gone on", |p| p.gesture()["place"].as_f64().is_some_and(|x| x < was - 0.08));
    let (went, long) = (was - p.gesture()["place"].as_f64().unwrap(), p.shape().seconds());
    // A run says its place 4 times a second.
    assert!((at.elapsed().as_secs_f64() - went * long * 4.0).abs() < 0.6, "{went:.2} of the way in {:?}", at.elapsed());
    assert_eq!((p.gesture()["starts"].as_u64(), p.h.state().stage_switch.run()), (Some(1), Some(run.as_str())));
    p.stop();
}

/// Keep it keeps the lines as they are drawn and says so. A performance kept as the movement plays opens
/// again with the same parts, the same speed and the same way. Seen failing with the parts, and then the
/// speed and the way, left out of what the run is given.
#[test]
fn a_performance_keeps_how_a_movement_is_heard() {
    let mut p = Page::open("performance");
    p.tick(Lane::Pitch);
    p.press("Backwards");
    p.set_speed(50);
    let server = p.h.state().guard_server.clone().unwrap();
    // As if it had been read from a recording: one kept from it, and a performance of that, know it too.
    let recording = p.dir.0.join("hum.wav");
    server.movement_came_from("Rising hum", &recording);
    p.press("Keep it");
    assert!(p.says("Kept as Rising hum 2, as it is drawn and not as you hear it. Rising hum is as it was."));
    let how = |v: serde_json::Value| ["takes", "speed", "reverse", "depth"].map(|k| v[k].clone());
    p.press("Hear it");
    p.until("it runs", |p| p.gesture()["starts"] == 0);
    p.hold_until("it plays", |x| x < 0.9);
    let heard = how(p.gesture());
    assert_eq!(heard, [serde_json::json!(["rhythm", "accent", "brightness", "decay"]), 0.5.into(), true.into(), 1.0.into()]);
    server.keep_performance("Tonight", Default::default(), false).unwrap();
    assert_eq!(server.look_at_performance("Tonight").unwrap().performance.take, Some(recording));
    p.stop();
    // The window's own go back to what they were at first.
    p.tick(Lane::Pitch);
    p.press("Backwards");
    p.set_speed(100);

    p.press("Start here");
    p.press("Play");
    p.press("Open");
    p.until("what was kept plays", |p| p.engine.policy_status().is_some_and(|s| s.name == "movement: Rising hum 2"));
    let opened = |p: &Page| {
        let run = p.h.state().performances.run.as_ref();
        run.and_then(|id| server.job_json(id)).map(|mut j| j["live"]["gesture"].take()).unwrap_or_default()
    };
    p.until("its run says how", |p| !opened(p).is_null());
    assert_eq!(how(opened(&p)), heard);
}

/// The computer's keys play the movement and not the patch, also the one that is held as Hear it is
/// pressed, and as it is pressed again while the run before still ends. Seen failing with the keys left
/// to the patch, with a held key made silent as it starts or while it waits, and with the brightness
/// judged on another key.
#[test]
fn the_key_that_is_held_on_the_computers_keyboard_plays_it() {
    // The keys that play the patch from this window.
    let patch = |p: &Page| p.h.state().held.sounding().to_vec();
    let mut p = Page::open("drawn-key");
    p.h.key_down(Key::S);
    p.until("it plays the patch", |p| patch(p) == [62]);
    p.press("Hear it");
    p.until("the held key plays it", |p| p.gesture()["moving"] == true);
    assert!(patch(&p).is_empty() && p.gesture()["starts"] == 1, "{}", p.gesture());
    // How far the brightness can go is worked out on the key that plays it.
    p.until("it is worked out on that key", |p| p.h.state().movement.short.from.as_ref().is_some_and(|(.., key)| *key == 62));
    // Off and on again within one frame.
    let before = p.h.state().stage_switch.run().map(str::to_owned);
    p.h.state_mut().set_stage_by_hand(StageMode::Off);
    p.h.state_mut().set_stage_by_hand(StageMode::Movement);
    assert_eq!(p.h.state().stage_switch.run().map(str::to_owned), before, "the run before still ends");
    p.until("it plays it again", |p| p.gesture()["moving"] == true && p.h.state().stage_switch.run() != before.as_deref());
    assert!(patch(&p).is_empty() && p.gesture()["starts"] == 1, "{}", p.gesture());
    p.press("Stop it");
    p.until("it has stopped", |p| p.engine.policy_status().is_none());
    assert!(patch(&p).is_empty(), "the patch sounds under a key that was the movement's");
    p.h.key_up(Key::S);
    p.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

/// What keeps it from being heard is said beside the button, which is shut for it. What is drawn can
/// still be changed. Seen failing with each of the three not looked at.
#[test]
fn what_is_in_its_way_is_said_beside_the_button() {
    // Before the page, so that it is dropped after it: it waits for the run, which ends with that.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut p = Page::open("in-the-way");
    let shut = |p: &mut Page, words: &str| {
        p.until(words, |p| p.says(words));
        assert!(p.h.get_by_label("Hear it").accesskit_node().is_disabled(), "{words}");
    };
    p.engine.write(|s| s.limiter.speaker_saver = false);
    shut(&mut p, "Turn on Speaker saver at the top of the window.");
    p.engine.write(|s| s.limiter.speaker_saver = true);
    p.until("nothing is in its way", |p| !p.h.get_by_label("Hear it").accesskit_node().is_disabled());

    p.engine.play_trajectory(&ps3300_core::factory::cluster_to_chord_trajectory()).unwrap();
    shut(&mut p, "Something else is playing. Stop it first.");
    p.engine.stop_and_panic();
    p.until("the trajectory is over", |p| p.engine.status().trajectory.is_none());

    // Another session's run is a job of its own.
    let other = p.h.state().guard_server.as_ref().unwrap().new_session();
    let id = {
        let _in = rt.enter();
        let chirp = StageMode::Chirp.policy(0.0, Singing::default()).unwrap();
        other.start_window_policy(chirp, None::<Duration>).unwrap()
    };
    shut(&mut p, "The synth is busy with a job. Wait for it to end, or press PANIC.");
    p.press("Smaller pitch");
    assert!(p.shape() != kept("Rising hum"));
    other.stop_window_policy(&id, "the test");
    p.until("nothing is in its way again", |p| !p.h.get_by_label("Hear it").accesskit_node().is_disabled());
}

/// What ends the run from outside is said, and nothing starts by itself afterwards. Seen failing with it
/// waiting for the synth as the other modes do.
#[test]
fn what_ends_it_from_outside_is_said_and_it_does_not_start_again() {
    // The toolbar names the trajectory too, until the worker has taken the PANIC that ends it.
    let trajectory = "trajectory Cluster to Chord started";
    for (tag, words) in [("panic", "Movement was ended by a PANIC"), ("trajectory", trajectory), ("gone", "Movement stopped: the synth went away.")] {
        let mut p = Page::open(tag);
        p.press("Hear it");
        p.until("it runs", |p| p.engine.policy_status().is_some());
        p.synth.play_key(60, true);
        // Not that it moves: what is read is told every 25 ticks, and a slow run is through the shape by then.
        p.until("it plays", |p| p.gesture()["starts"].as_u64() > Some(0));
        match tag {
            "panic" => p.engine.stop_and_panic(),
            "trajectory" => drop(p.engine.play_trajectory(&ps3300_core::factory::cluster_to_chord_trajectory()).unwrap()),
            _ => p.engine.select_port(None).unwrap(),
        }
        p.until("it ends", |p| p.engine.policy_status().is_none() && p.h.state().stage_switch.mode() == StageMode::Off);
        match tag {
            "panic" => p.until("the sound is back", |p| p.engine.live_patch() == p.home.patch()),
            "trajectory" => {
                p.until("why not now is said first", |p| p.says("Something else is playing. Stop it first."));
                p.engine.stop_and_panic();
            }
            _ => {
                p.until("why not now is said first", |p| p.says("No synth is connected, so it cannot be heard."));
                p.synth.play_key(60, false);
                p.engine.set_demo(Some(p.synth.clone())).unwrap();
            }
        }
        p.until(tag, |p| p.says(words));
        for _ in 0..40 {
            p.h.step();
            assert!(p.engine.policy_status().is_none() && p.h.state().stage_switch.mode() == StageMode::Off, "{tag}: it started again");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Closing the window ends what it plays. Seen failing with the run let on.
#[test]
fn closing_the_window_stops_it() {
    let mut p = Page::open("close");
    p.press("Hear it");
    p.until("it runs", |p| p.engine.policy_status().is_some());
    let why = p.h.state().scene_to_save("Verse").unwrap_err();
    assert!(why.contains("A movement is playing"), "{why}");
    p.synth.play_key(60, true);
    p.until("it plays", |p| p.gesture()["moving"] == true);
    p.h.get_by_label("Close window").click();
    p.until("it has stopped", |p| p.engine.policy_status().is_none());
    p.synth.play_key(60, false);
    p.until("the sound is back", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    assert!(!p.h.state().movement.open && p.h.state().stage_switch.mode() == StageMode::Off);
}

/// An app with no synth that has not shown the window yet, with `keeps` in its folder.
fn fresh(tag: &str, keeps: &[Expression]) -> (Dir, Harness<'static, Ps3300App>, Ends) {
    let dir = Dir::new(tag);
    let store = Store::new(dir.0.join("expressions"));
    for e in keeps {
        store.save_new(e).unwrap();
    }
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), Arc::new(AudioHub::new()));
    let h = window(engine.clone(), Some(server), &dir);
    (dir, h, Ends(engine))
}

/// Asked for by name before the window has looked at the folder, it knows what is kept there: the name
/// it offers for a copy is free, and one that is missing or cannot be read is said over the movement
/// shown. Seen failing with the folder looked at afterwards: it offered "Rising hum 2", and nothing was
/// said of the missing one.
#[test]
fn asked_for_by_name_first_of_all_it_knows_what_is_kept() {
    let (_dir, mut h, _ends) = fresh("movement-first", &[Expression { name: "Rising hum 2".into(), ..kept("Rising hum") }]);
    h.state_mut().open_movement(Some("Rising hum"));
    h.run_steps(SETTLE);
    h.get_by_label("Keep it").click();
    h.run_steps(SETTLE);
    assert!(h.query_by_label_contains("Kept as Rising hum 3. Rising hum is as it was.").is_some(), "{:?}", h.state().movement.said);

    for (name, words) in [("Gone", "There is no movement named \"Gone\". Choose one from the list."), ("Torn", "Torn.expression.json")] {
        let (dir, mut h, _ends) = fresh("movement-gone", &[]);
        std::fs::create_dir_all(dir.0.join("expressions")).unwrap();
        std::fs::write(dir.0.join("expressions/Torn.expression.json"), "{").unwrap();
        h.state_mut().open_movement(Some(name));
        h.run_steps(SETTLE);
        assert!(h.query_by_label_contains(words).is_some(), "{name}: {:?}", h.state().movement.said);
        assert!(h.query_by_label("Loudness over time").is_some() && h.state().movement.name == "Rising hum");
    }
}

/// With no synth the button is shut and says why, and everything else works. Seen failing with the link
/// not looked at.
#[test]
fn with_no_synth_it_says_so_beside_the_button() {
    let (_dir, mut h, _ends) = fresh("movement-none", &[]);
    h.state_mut().open_movement(Some("Breathe"));
    h.run_steps(SETTLE);
    let says = h.get_by_label_contains("No synth is connected, so it cannot be heard").rect();
    let button = h.get_by_label("Hear it").rect();
    assert!(says.y_range().contains(button.center().y) && says.left() > button.right(), "{says:?} beside {button:?}");
    h.get_by_label("Hear it").click();
    h.run_steps(SETTLE);
    assert!(h.state().engine.policy_status().is_none() && h.state().stage_switch.mode() == StageMode::Off);
    h.get_by_label("Smaller loudness").click();
    h.run_steps(SETTLE);
    h.get_by_label("Keep it").click();
    h.run_steps(SETTLE);
    assert!(h.query_by_label_contains("Kept as Breathe 2").is_some());
}

/// The window over the front panel in a window of `size`, showing `play`. In a box, since a test's stack
/// does not hold four of them.
fn picture(size: [f32; 2], play: Play, set: impl FnOnce(&mut Movement)) -> Box<Harness<'static, Ps3300App>> {
    let dir = ps3300_core::test_dir::fresh("movement-pictures");
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let mut status = engine.status();
    status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    status.midi_enabled = true;
    let mut h = Box::new(
        Harness::builder()
            .with_size((size[0], size[1]))
            .with_pixels_per_point(1.0)
            .wgpu()
            .build_eframe(move |cc| Ps3300App::new(None, cc, engine, PresetLibrary::new(dir), 3300, true)),
    );
    h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
    h.state_mut().movement.shown = Some(play);
    h.state_mut().open_movement(Some("Rising hum"));
    set(&mut h.state_mut().movement);
    h.run_steps(SETTLE);
    h.remove_cursor();
    h.run_steps(SETTLE);
    h
}

fn at_rest() -> Play {
    Play { ready: Ok(()), on: false, at: None, ended: false, problem: None, keeps: true }
}

/// As it opens; while it plays, changed, with a stretch the sound cannot follow; one that goes round,
/// with no synth; and two of its parts off while the rest plays.
#[test]
fn the_window_at_rest_changed_and_playing_at_both_sizes() {
    let changed = |m: &mut Movement| {
        m.change(|e| e.scale(Lane::Pitch, BIGGER));
        m.change(|e| e.pull(Lane::Pitch, 50, 3.0, 0.15));
        m.change(|e| e.smooth(Lane::Accent));
        m.change(|e| e.draw(Lane::Brightness, &[(1.6, 0.25), (2.2, -0.4)]));
        m.change(|e| e.add_strike(1.0).map(drop));
    };
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let none = Play { ready: Err("No synth is connected, so it cannot be heard. You can draw and keep it all the same.".into()), ..at_rest() };
        let mut round = picture(size, none, |_| {});
        round.state_mut().open_movement(Some("Breathe"));
        round.run_steps(SETTLE);
        let playing = Play { on: true, at: Some(1.3), ..at_rest() };
        // Its strikes, dying away, and its brightness alone, at half speed and from its end.
        let part = |m: &mut Movement| (m.off, m.speed, m.backwards) = (vec![Lane::Accent, Lane::Pitch], 50, true);
        let part = picture(size, playing.clone(), part);
        for (name, mut h) in [("movement", picture(size, at_rest(), |_| {})), ("movement_plays", picture(size, playing, changed)), ("movement_round", round), ("movement_part", part)] {
            h.snapshot(format!("{name}{tail}"));
            snapshots.extend(h.take_snapshot_results());
        }
    }
}

/// It opens over the keys on the screen and leaves them free to hold. Seen failing with strips as high as
/// the window has room for, which hid most of them at the two smaller sizes.
#[test]
fn it_leaves_the_keys_on_the_screen_free() {
    for size in [crate::app::MIN_WINDOW, [1280.0, 800.0], crate::app::DEFAULT_WINDOW] {
        let h = picture(size, at_rest(), |_| {});
        let keys = h.get_by_label("Keyboard C3 to C7").rect();
        let window = h.ctx.memory(|m| m.areas().top_layer_id(VIEW_ORDER).and_then(|top| m.area_rect(top.id))).unwrap();
        assert!(window.bottom() < keys.top() + keys.height() / 6.0, "{size:?}: down to {}, over keys from {} to {}", window.bottom(), keys.top(), keys.bottom());
    }
}

/// The most it says of a value, and what it says while it waits for a key, stand on one line at the least
/// size, so that nothing moves as the pointer goes along a strip. Seen failing with the longer words it
/// had for a sound that stops short.
#[test]
fn what_it_says_of_a_value_and_of_the_keys_is_one_line() {
    let light = Expression { name: "Light".into(), frame_s: 0.5, lanes: Lanes { brightness_oct: vec![5.88; 41], ..Default::default() }, ..kept("Breathe") };
    let mut h = picture(crate::app::MIN_WINDOW, Play { on: true, ..at_rest() }, |m| {
        m.drafts.push(("Light".into(), Draft::new(Arc::new(light))));
        (m.name, m.depth) = ("Light".into(), 50);
    });
    let strip = h.get_by_label("Brightness over time").rect();
    h.hover_at(strip.center() + Vec2::new(60.0, 0.0));
    h.run_steps(SETTLE);
    let row = h.get_by_label("Keep as").rect().height();
    for words in ["5.88 octaves brighter than the sound (2.94 at 50%). This sound cannot go that far.", "Hold a key to hear it. The computer's A S D F play too."] {
        let said = h.get_by_label_contains(words).rect().height();
        assert!(said <= row, "{said} points high in a row of {row}: {words}");
    }
}

/// Kept under the longest name from another with the longest, it says so on one line at the least size, so
/// the window grows no further over the keys. Seen failing with an answer that wraps.
#[test]
fn what_it_says_of_a_long_name_is_one_line() {
    let long = |c: &str| c.repeat(NAME_MAX);
    let (_dir, mut kept_in, _ends) = fresh("movement-long", &[Expression { name: long("W"), ..kept("Rising hum") }]);
    kept_in.state_mut().open_movement(Some(&long("W")));
    kept_in.state_mut().movement.backwards = true;
    kept_in.state_mut().movement.keep_as = long("M");
    kept_in.run_steps(SETTLE);
    kept_in.get_by_label("Keep it").click();
    kept_in.run_steps(SETTLE);
    let said = kept_in.state().movement.said.clone().unwrap();
    assert!(!said.1 && said.0.contains(&long("M")) && said.0.contains("not as you hear it"), "{said:?}");

    let high = |said| {
        let h = picture(crate::app::MIN_WINDOW, at_rest(), |m| m.said = said);
        h.ctx.memory(|m| m.areas().top_layer_id(VIEW_ORDER).and_then(|top| m.area_rect(top.id))).unwrap()
    };
    assert_eq!(high(Some(said)), high(None));
}

/// With every line it can have at once, all of it is still inside the window at its least size. Seen
/// failing with strips that do not shrink.
#[test]
fn the_fullest_window_fits_the_least_size() {
    let [w, high] = crate::app::MIN_WINDOW;
    let refused = Play { ready: Err("No synth is connected, so it cannot be heard. You can draw and keep it all the same.".into()), ..at_rest() };
    let h = picture([w, high], refused, |m| m.said = Some(("Its pitch would go 24.66 semitones from the key, and a movement holds 24 either way.".into(), true)));
    let page = Rect::from_min_size(Pos2::ZERO, Vec2::new(w, high));
    for label in ["Which movement", "Loudness over time", "Strikes over time", "Hear it", "Depth", "Keep it"] {
        // The depth is a slider and a number beside it.
        for at in h.query_all_by_label(label).map(|n| n.rect()) {
            assert!(page.contains_rect(at), "{label} at {at:?}");
        }
        assert!(h.query_all_by_label(label).count() > 0, "{label} is not there");
    }
    let said = h.get_by_label_contains("Its pitch would go").rect();
    assert!(page.contains_rect(said), "{said:?}");
}
