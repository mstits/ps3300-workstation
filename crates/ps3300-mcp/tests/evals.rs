//! Eval harness: scripted end-to-end tasks, each with a pass rule, run against the offline engine
//! (MIDI off) and the golden fixtures in ps3300-audio. Tool calls go through an MCP client talking
//! to the server over an in-memory pipe, as a stdio client would. The pass table goes to stderr:
//! `cargo test -p ps3300-mcp --test evals -- --nocapture` shows it. A failed run, a failed row or a
//! task that panics, also writes the table to a file under `target/tmp/evals-failures/`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ps3300_audio::fixtures;
use ps3300_audio::voice::synthetic;
use ps3300_core::codec::{bipolar_to_cc, unit_to_cc};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::preset::PresetLibrary;
use ps3300_core::profile::{self, ProfileStore, UnitIdentity, UnitProfile};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::scala::Scale;
use ps3300_core::semantic::PartialSemanticPatch;
use ps3300_core::smf::{self, TrackOut};
use ps3300_core::{cc, curves, factory};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::search::{self, Clock, CoordinateDescent, Limits, Measurement, Measuring, Objective, Param, Search, Space};
use ps3300_mcp::voice_map;
use ps3300_midi::{Engine, EngineConfig, FakeSynth};
use rmcp::{RoleClient, ServiceExt};
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::RunningService;
use serde_json::{Value, json};

type Client = RunningService<RoleClient, ClientConfig>;

struct Row {
    task: &'static str,
    rule: String,
    measured: String,
    pass: bool,
}

/// An offline engine, a server on it with exports jailed under `dir`, and a client. The curve:
/// the evals tune by 7-bit CC on an engine with no edit buffer, which a table refuses.
async fn connect(dir: &std::path::Path) -> (Arc<Engine>, Client) {
    let engine = Engine::start(EngineConfig { midi_enabled: false, pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
    let jail = SaveJail::new("save_mid", Some(dir.join("exports")), vec![]).require_extension("mid");
    // Each offline client gets its own hub and one explicitly approved fixture directory.
    std::fs::create_dir_all(dir).unwrap();
    let hub = Arc::new(ps3300_audio::AudioHub::new());
    let fixtures = fixtures::path("vowel_ah.wav");
    let input = if dir.ends_with("voice") { fixtures.parent().unwrap() } else { dir };
    hub.set_agent_input_from_window(Some(input)).unwrap();
    let server = Ps3300McpServer::with_hub(Some(dir), engine.clone(), PresetLibrary::new(dir.join("presets")), hub)
        .with_export_jail(jail);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    (engine, ClientConfig::default().serve(client_end).await.unwrap())
}

/// Calls `tool` and returns its JSON reply; a refusal fails the eval run.
async fn call(client: &Client, tool: &'static str, args: Value) -> Value {
    let r = client.call_tool(CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone())).await.unwrap();
    let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
    assert_ne!(r.is_error, Some(true), "{tool} refused: {text}");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{tool}: {e}: {text}"))
}

fn fixture(file: &str) -> String {
    fixtures::path(file).canonicalize().unwrap().display().to_string()
}

async fn wait_until(mut done: impl FnMut() -> bool, ms: u64) -> bool {
    let until = std::time::Instant::now() + Duration::from_millis(ms);
    while std::time::Instant::now() < until {
        if done() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    done()
}

fn cc_of(v: &Value) -> i32 {
    i32::from(unit_to_cc(v.as_f64().unwrap() as f32))
}

/// The vowel's resonators, as 7-bit values, against the knobs the band laws give for the
/// formants the fixture was built with.
async fn vowel_to_resonators(client: &Client) -> Vec<Row> {
    let v = call(client, "voice_to_patch", json!({"wav": fixture("vowel_ah.wav"), "panels": [1]})).await;
    let panel = &v["patch"]["panel_1"];
    (0..3)
        .map(|band| {
            let (hz, _) = synthetic::AH[band];
            let want = i32::from(unit_to_cc(voice_map::reso_knob(band, hz).value));
            let got = cc_of(&panel[format!("reso_{}", band + 1)]);
            Row {
                task: "voice_to_patch vowel_ah",
                rule: format!("reso_{} within 1 step of the F{} {hz} Hz knob ({want})", band + 1, band + 1),
                measured: format!("{got}"),
                pass: (got - want).abs() <= 1,
            }
        })
        .collect()
}

/// The vibrato fixture's rate as MG1 FREQ, and its rate and depth as read.
async fn vibrato_to_mg1(client: &Client) -> Vec<Row> {
    let v = call(client, "voice_to_patch", json!({"wav": fixture("vibrato_a3.wav"), "panels": [1]})).await;
    let panel = &v["patch"]["panel_1"];
    let want = i32::from(unit_to_cc(curves::MG1_RATE.inverse(fixtures::VIBRATO_HZ).knob as f32));
    let got = cc_of(&panel["mg1_freq"]);
    let read = &v["voice"]["notes"][0]["vibrato"];
    let (rate, depth) = (read["rate_hz"].as_f64().unwrap_or(0.0), read["depth_cents"].as_f64().unwrap_or(0.0));
    vec![
        Row {
            task: "voice_to_patch vibrato_a3",
            rule: format!("mg1_freq within 1 step of the {} Hz knob ({want})", fixtures::VIBRATO_HZ),
            measured: format!("{got}"),
            pass: (got - want).abs() <= 1,
        },
        Row {
            task: "voice_to_patch vibrato_a3",
            rule: format!("rate within 0.2 Hz of {}, depth within 5 cents of {}", fixtures::VIBRATO_HZ, fixtures::VIBRATO_CENTS),
            measured: format!("{rate:.2} Hz, {depth:.1} cents"),
            pass: (rate - fixtures::VIBRATO_HZ).abs() <= 0.2 && (depth - fixtures::VIBRATO_CENTS).abs() <= 5.0,
        },
        Row {
            task: "voice_to_patch vibrato_a3",
            rule: "sg_mod_on true and sg_mod_mg1 above 0".into(),
            measured: format!("{} {}", panel["sg_mod_on"], panel["sg_mod_mg1"]),
            pass: panel["sg_mod_on"] == true && panel["sg_mod_mg1"].as_f64().unwrap_or(0.0) > 0.0,
        },
    ]
}

/// The swell's mixer volume never falls before the top and reaches its top within 30 ms of the
/// fixture's.
async fn swell_to_volume(client: &Client) -> Vec<Row> {
    let v = call(client, "voice_to_gesture", json!({"wav": fixture("swell_a3.wav")})).await;
    let traj = &v["trajectory"];
    let duration = traj["duration_ms"].as_f64().unwrap() / 1000.0;
    let offset = v["gesture"]["take_offset_s"].as_f64().unwrap();
    let points: Vec<(f64, f64)> = traj["keyframes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| (offset + k["time_norm"].as_f64().unwrap() * duration, k["patch_target"]["mixer"]["ch1_volume"].as_f64().unwrap()))
        .collect();
    let peak = points.iter().map(|p| p.1).fold(0.0, f64::max);
    let reached = points.iter().find(|(_, vol)| *vol >= 0.9 * peak).map_or(f64::NAN, |(t, _)| *t);
    let silent = points.iter().filter(|(t, _)| *t <= fixtures::SWELL_START_S).all(|(_, vol)| *vol == 0.0);
    let rising = points.windows(2).take_while(|w| w[0].0 < reached).all(|w| w[1].1 >= w[0].1);
    vec![Row {
        task: "voice_to_gesture swell_a3",
        rule: format!(
            "volume 0 until {} s, then rising to 90% of its peak within 30 ms of {} s",
            fixtures::SWELL_START_S,
            fixtures::SWELL_TOP_S
        ),
        measured: format!("90% of {peak:.3} at {reached:.3} s, silent {silent}, rising {rising}"),
        pass: silent && rising && (reached - fixtures::SWELL_TOP_S).abs() <= 0.03,
    }]
}

/// Time that moves only by the takes.
#[derive(Default)]
struct TakeClock(AtomicU64);

impl Clock for TakeClock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

/// A bowl around `target`, read at each knob's 7-bit value, plus Gaussian noise from a fixed
/// xorshift seed. Each take advances the clock 2 s.
struct Bowl {
    target: Vec<f64>,
    sd: f64,
    rng: u64,
    clock: Arc<TakeClock>,
}

impl Bowl {
    fn gauss(&mut self) -> f64 {
        let mut uniform = || {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            ((self.rng >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        };
        let (u, v) = (uniform(), uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
}

impl Objective for Bowl {
    fn describe(&self) -> Value {
        json!({"eval": "bowl"})
    }

    fn take_time(&self) -> Duration {
        Duration::from_secs(2)
    }

    /// The step measure reports against a reference, as the real objective declares.
    fn resolution(&self) -> f64 {
        0.1
    }

    fn measure<'a>(&'a mut self, _patch: &'a PartialSemanticPatch, knobs: &'a [f64]) -> Measuring<'a> {
        Box::pin(async move {
            self.clock.0.fetch_add(2000, Ordering::SeqCst);
            let seven_bit = |v: f64| f64::from(unit_to_cc(v as f32)) / 127.0;
            let bowl: f64 = knobs.iter().zip(&self.target).map(|(x, t)| 10.0 * (seven_bit(*x) - t).powi(2)).sum();
            Ok(Measurement { score: Some(bowl + self.sd * self.gauss()), detail: json!({}), ..Default::default() })
        })
    }
}

/// Coordinate descent on a noisy four-knob bowl: the best must beat the seed by more than the
/// noise the search measured, inside the 120-take cap.
async fn search_beats_noise() -> Vec<Row> {
    let names = ["panel_2.cutoff", "panel_2.peak", "panel_2.reso_1", "mixer.ch2_volume"];
    let params = names.iter().map(|n| Param::parse(n, None).unwrap()).collect();
    let space = Space::new(params, curves::CUTOFF_KEY, &ps3300_core::semantic::SemanticPatch::default()).unwrap();
    let clock = Arc::new(TakeClock::default());
    let bowl = Bowl { target: vec![0.7, 0.25, 0.55, 0.6], sd: 0.05, rng: 0x00e7_a15e, clock: clock.clone() };
    let mut s = Search::new(space.clone(), bowl, Limits::new(Some(120), Some(10.0), None).unwrap(), clock, &[0.2, 0.7, 0.1, 0.3]);
    let why = search::run(&mut s, &mut CoordinateDescent::new(&space)).await;
    let r = s.report();
    let (seed, best, noise) = (r["seed"]["score"].as_f64(), r["best"]["score"].as_f64(), r["noise"]["value"].as_f64());
    let margin = match (seed, best, noise) {
        (Some(a), Some(b), Some(n)) => Some((a - b, n)),
        _ => None,
    };
    vec![Row {
        task: "search_patch coordinate descent",
        rule: "seed minus best above the noise, improved, at most 120 takes".into(),
        measured: margin.map_or(format!("no scores: {why}"), |(gain, n)| format!("{gain:.3} vs noise {n:.3}, {} takes", s.takes())),
        pass: r["improved"] == true && margin.is_some_and(|(gain, n)| gain > n) && s.takes() <= 120,
    }]
}

fn gesture() -> Value {
    json!({
        "name": "Eval gesture",
        "duration_ms": 1000,
        "keyframes": [
            {"time_norm": 0.0, "patch": {"panel_1": {"cutoff": 0.15}, "mixer": {"ch2_volume": 0.4}},
             "note_events": [{"notes": [48, 55], "velocity": 100, "action": "hold"}]},
            {"time_norm": 0.6, "easing": "ease_in_out_cubic", "patch": {"panel_1": {"cutoff": 0.85}, "panel_3": {"peak": 0.5}}},
            {"time_norm": 1.0, "easing": "exponential_out", "patch": {"mixer": {"ch2_volume": 0.9}, "all_panels": {"fine_cents": -9.0}}}
        ],
        "audition_notes": [
            {"time_norm": 0.25, "notes": [67], "action": "hold", "panel": 2},
            {"time_norm": 0.5, "notes": [67], "action": "release", "panel": 2}
        ]
    })
}

fn targets() -> impl Iterator<Item = (CcTarget, u8)> {
    [CcTarget::Mixer, CcTarget::Panel(0), CcTarget::Panel(1), CcTarget::Panel(2)].into_iter().flat_map(|t| (0..128u8).map(move |cc| (t, cc)))
}

fn differing(a: &HardwarePatch, b: &HardwarePatch) -> usize {
    targets().filter(|(t, cc)| a.get(*t, *cc) != b.get(*t, *cc)).count()
}

/// export_gesture, then play_midi_file reading the file back: the plan holds what the export
/// wrote, and playing the file leaves the same patch as playing the trajectory.
async fn export_round_trip(dir: &std::path::Path) -> Vec<Row> {
    let (played_engine, played) = connect(&dir.join("played")).await;
    let (file_engine, file) = connect(&dir.join("file")).await;
    let start = played_engine.live_patch();
    let export = call(&file, "export_gesture", json!({"trajectory": gesture(), "tempo_bpm": 97, "save_mid": "eval.mid"})).await;
    let path = export["path"].as_str().unwrap().to_string();
    let tracks = export["tracks"].as_array().unwrap();
    let count = |i: usize, k: &str| tracks[i][k].as_u64().unwrap_or(0);
    let dry = call(&file, "play_midi_file", json!({"path": path, "dry_run": true, "channel_routing": true})).await;
    let plan = &dry["plan"];
    let want_notes = json!({"panel_1": count(0, "notes"), "panel_2": count(1, "notes"), "panel_3": count(2, "notes"), "all_panels": count(4, "notes")});
    let want_ccs: u64 = (0..5).map(|i| count(i, "control_changes")).sum();
    let got_ccs = (plan["file_control_changes"].as_u64(), plan["skipped_control_changes"].as_u64());
    let mut rows = vec![Row {
        task: "export_gesture then play_midi_file dry run",
        rule: format!("notes per panel {want_notes} and {want_ccs} CCs kept, none skipped"),
        measured: format!("{} and {:?}", plan["notes_per_panel"], got_ccs),
        pass: plan["notes_per_panel"] == want_notes && got_ccs == (Some(want_ccs), Some(0)),
    }];

    call(&played, "play_trajectory", json!({"trajectory": gesture()})).await;
    call(&file, "play_midi_file", json!({"path": path, "channel_routing": true})).await;
    let ended = wait_until(|| played_engine.status().trajectory.is_none() && file_engine.status().midi_playback.is_none(), 5000).await;
    let (a, b) = (played_engine.live_patch(), file_engine.live_patch());
    let diff = differing(&a, &b);
    let moved = differing(&start, &a);
    rows.push(Row {
        task: "export_gesture then play_midi_file",
        rule: "the file leaves the patch the trajectory leaves, every CC".into(),
        measured: format!("{diff} of 512 differ ({moved} moved), ended {ended}"),
        pass: ended && diff == 0 && moved > 0,
    });
    rows
}

/// A C major triad played with tuning adaptive_ji: the panel the chord goes to ends with all 12
/// TEMPERAMENT pots at the 5-limit scale above C (presets/scales/just_intonation_5limit.scl),
/// each through the measured pot law, on the wire as 7-bit CCs.
async fn ji_triad_pots(dir: &std::path::Path) -> Vec<Row> {
    let (engine, client) = connect(&dir.join("ji")).await;
    std::fs::create_dir_all(dir.join("ji")).unwrap();
    let path = dir.join("ji").canonicalize().unwrap().join("triad.mid");
    let events: Vec<(u64, [u8; 3])> = [60u8, 64, 67].iter().flat_map(|&k| [(0, [0x90, k, 100]), (500, [0x80, k, 0])]).collect();
    std::fs::write(&path, smf::write_format_1("triad", smf::tempo_us(120.0), &[TrackOut { name: "triad".into(), events }])).unwrap();
    let dry = call(&client, "play_midi_file", json!({"path": path, "dry_run": true, "tuning": "adaptive_ji"})).await;
    let panel = dry["plan"]["tuning"]["first_retunes"][0]["panel"].as_u64().unwrap_or(0) as usize;
    call(&client, "play_midi_file", json!({"path": path, "tuning": "adaptive_ji"})).await;
    let ended = wait_until(|| engine.status().midi_playback.is_none(), 5000).await;

    let scl = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets/scales/just_intonation_5limit.scl")).unwrap();
    let scale = Scale::parse(&scl).unwrap();
    let live = engine.live_patch();
    let mut off = Vec::new();
    for k in 0..12 {
        let target = if k == 0 { 0.0 } else { scale.cents[k - 1] - 100.0 * k as f64 };
        let want = i32::from(bipolar_to_cc(engine.pot_law().for_panel(panel.saturating_sub(1)).sent_for(k, target).knob as f32, 100.0));
        let got = (1..=3).contains(&panel).then(|| i32::from(live.get(CcTarget::Panel(panel as u8 - 1), cc::panel::TEMPERAMENT[k])));
        if got.is_none_or(|g| (g - want).abs() > 1) {
            off.push(format!("{k}: {got:?} for {want}"));
        }
    }
    vec![Row {
        task: "play_midi_file adaptive_ji C major triad",
        rule: "the chord's panel has 12 pot CCs within 1 step of the 5-limit scale through the pot law".into(),
        measured: format!("panel {panel}, ended {ended}, off: {}", if off.is_empty() { "none".into() } else { off.join(", ") }),
        pass: ended && (1..=3).contains(&panel) && off.is_empty(),
    }]
}

// Each load reports the age of the same measurements in whole wall-clock seconds.
// Allow only a common advance bounded by the seconds crossed during the two calls.
fn same_load(first: &Value, second: &Value, elapsed_s: u64) -> bool {
    let mut normalized = second.clone();
    let mut advance = None;
    let Some(rows) = normalized["tuning"]["applied"].as_array_mut() else { return false };
    for (index, row) in rows.iter_mut().enumerate() {
        let Some(age) = first["tuning"]["applied"][index]["age_s"].as_u64() else { return false };
        let Some(delta) = row["age_s"].as_u64().and_then(|s| s.checked_sub(age)) else { return false };
        if delta > elapsed_s || *advance.get_or_insert(delta) != delta {
            return false;
        }
        row["age_s"] = json!(age);
    }
    &normalized == first
}

#[test]
fn repeat_load_across_second_boundary() {
    let reply = |age, cents| json!({"tuning":{"applied":[{"age_s":age,"fine_cents":cents}]}});
    let first = reply(30, 2);
    assert!(same_load(&first, &reply(31, 2), 1));
    assert!(!same_load(&first, &reply(31, 3), 1));
    assert!(!same_load(&first, &reply(29, 2), 1));
    assert!(!same_load(&first, &reply(32, 2), 1));
}

/// A preset that stores its intended pitch, loaded on a known unit whose profile holds the
/// 2026-12-09 calibration: each panel's FINE and 12 pot CCs are the preset's stored values plus
/// that day's proposal.
async fn profile_corrected_load(dir: &std::path::Path) -> Vec<Row> {
    let fake = FakeSynth::new();
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
    engine.device_inquiry();
    let answered = wait_until(|| engine.status().capabilities.is_some(), 5000).await;
    let caps = engine.status().capabilities.expect("the fake synth answered the inquiry");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/calibration/2026-12-09-before.json");
    let calibration: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut profile = UnitProfile::new(UnitIdentity::new(caps.identity, &caps.manufacturer, caps.family, caps.member, caps.version));
    profile.record_tuning(profile::tunings_from_calibration(&calibration));
    ProfileStore::new(dir.join("unit").join("profiles")).save(&profile).unwrap();
    let server = Ps3300McpServer::new(Some(&dir.join("unit")), engine.clone(), PresetLibrary::new(dir.join("unit").join("presets")));
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();

    let name = "Thin Pulse Lead";
    let seconds = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let began = seconds();
    let v = call(&client, "load_preset", json!({"name": name})).await;
    let stored = factory::find(name).unwrap().patch;
    let live = engine.live_patch();
    let mut rows = vec![Row {
        task: "load_preset on a profiled unit",
        rule: "the load reports intended pitch, calibrated, all three panels from the profile".into(),
        measured: format!("{} {} {:?}", v["tuning"]["stored_as"], v["tuning"]["calibrated"], v["tuning"]["applied"].as_array().map(|a| a.iter().map(|x| x["source"].clone()).collect::<Vec<_>>())),
        pass: answered
            && v["tuning"]["stored_as"] == "intended"
            && v["tuning"]["calibrated"] == true
            && v["tuning"]["applied"].as_array().is_some_and(|a| a.len() == 3 && a.iter().all(|x| x["source"] == "profile")),
    }];
    for p in 0..3 {
        let proposal = &calibration["panels"][p]["proposal"];
        let cents = |stored: f32, add: &Value| i32::from(bipolar_to_cc((stored + add.as_f64().unwrap() as f32).clamp(-100.0, 100.0), 100.0));
        let mut wanted = vec![(cc::panel::SG_FINE, cents(stored.panels[p].fine_cents, &proposal["fine_cents"]))];
        wanted.extend((0..12).map(|k| (cc::panel::TEMPERAMENT[k], cents(stored.panels[p].temperament_cents[k], &proposal["temperament_cents"][k]))));
        let off: Vec<String> = wanted
            .iter()
            .filter_map(|&(cc, want)| {
                let got = i32::from(live.get(CcTarget::Panel(p as u8), cc));
                ((got - want).abs() > 1).then(|| format!("CC {cc}: {got} for {want}"))
            })
            .collect();
        rows.push(Row {
            task: "load_preset on a profiled unit",
            rule: format!("panel {} FINE and 12 pot CCs within 1 step of stored plus the 2026-12-09 proposal", p + 1),
            measured: if off.is_empty() { "all 13 within 1 step".into() } else { off.join(", ") },
            pass: off.is_empty(),
        });
    }
    // A second load of the same preset gives the same answer and leaves the same patch.
    let split = call(&client, "load_preset", json!({"name": name})).await;
    let same = same_load(&v, &split, seconds().saturating_sub(began));
    let same_patch = engine.live_patch() == live;
    rows.push(Row {
        task: "load_preset on a profiled unit",
        rule: "a second load gives the same answer apart from elapsed profile age and the same live patch".into(),
        measured: format!("answer consistent {same}, patch equal {same_patch}"),
        pass: same && same_patch,
    });
    engine.shutdown();
    rows
}

/// A slow LEFT cutoff sweep at resolution fine, on a fake synth holding a full edit buffer: the dry
/// run plans the dumps, and the run sends no more than planned, each the synth's own image with
/// only LEFT cutoff's two bytes changed, carrying values between the 7-bit CC steps.
async fn fine_sweep_dumps() -> Vec<Row> {
    let fake = FakeSynth::new();
    let original = ps3300_midi::fake_synth::filled_image(21, "Eval Pad");
    fake.set_edit_buffer(original.clone());
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    engine.write(|s| s.limiter.speaker_saver = false);
    engine.request_current_dump();
    let read = wait_until(|| engine.last_edit_buffer_dump().is_some(), 2000).await;
    let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-evals-fine-unused")));
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    let traj = json!({"name": "Eval fine sweep", "duration_ms": 1000, "keyframes": [
        {"time_norm": 0.0, "patch_target": {"panel_1": {"cutoff": 0.30}}},
        {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 0.40}}}]});
    let dry = call(&client, "play_trajectory", json!({"trajectory": traj, "resolution": "fine", "dry_run": true})).await;
    let planned = dry["fine"]["dumps"].as_u64().unwrap_or(0);
    let mut rows = vec![Row {
        task: "play_trajectory resolution fine dry run",
        rule: "fine, 11 dumps at 10 per second, panel_1.cutoff only".into(),
        measured: format!("{} {} at {} of {}", dry["resolution"], planned, dry["fine"]["rate_hz"], dry["fine"]["fields"]),
        pass: read && dry["resolution"] == "fine" && planned == 11 && dry["fine"]["rate_hz"] == 10.0 && dry["fine"]["fields"] == json!(["panel_1.cutoff"]),
    }];
    let from = fake.received().len();
    let run = call(&client, "play_trajectory", json!({"trajectory": traj, "resolution": "fine"})).await;
    let ended = wait_until(|| engine.status().trajectory.is_none(), 5000).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let dumps: Vec<ps3300_midi::ProgramImage> =
        fake.received()[from..].iter().filter_map(|m| ps3300_midi::sysex::dump_image(m)).filter(|(slot, _)| slot.is_none()).map(|(_, i)| i).collect();
    let only_cutoff = dumps.iter().all(|d| d.diff(&original).iter().all(|&o| o == 448 + 48 || o == 448 + 49));
    let values: Vec<u16> = dumps.iter().filter_map(|d| d.ten_bit(CcTarget::Panel(0), cc::panel::DLPF_CUTOFF)).collect();
    let between = values.iter().filter(|&&x| ps3300_midi::sysex::cc_to_10bit(ps3300_midi::sysex::tenbit_to_cc(x)) != x).count();
    rows.push(Row {
        task: "play_trajectory resolution fine",
        rule: "2 to 11 dumps, each changing only LEFT cutoff's bytes, some between CC steps".into(),
        measured: format!("{} {}, ended {ended}, {} dumps, only cutoff {only_cutoff}, {between} between steps: {values:?}", run["resolution"], run["fine"]["dumps"], dumps.len()),
        pass: ended && run["resolution"] == "fine" && (2..=planned as usize).contains(&dumps.len()) && only_cutoff && between > 0,
    });
    engine.shutdown();
    rows
}

/// The "Thirty-Six Strings" score (scripts/showcase/thirty_six_strings.mid) as the runner plays it,
/// by dry run: the progression window on the rotating buffer at 7-limit with no compromise, the
/// glide chord on every panel, the melody on LEFT alone, and the pair's drone plan on CENTER and
/// RIGHT at 60 BPM.
async fn thirty_six_strings(client: &Client, exports: &std::path::Path) -> Vec<Row> {
    std::fs::create_dir_all(exports).unwrap();
    let path = exports.canonicalize().unwrap().join("thirty_six_strings.mid");
    std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/showcase/thirty_six_strings.mid"), &path).unwrap();
    let path = path.display().to_string();
    let rotation = call(
        client,
        "play_midi_file",
        json!({"path": path, "start_s": 150, "end_s": 570, "tuning": "adaptive_ji", "ji_limit": 7, "dry_run": true}),
    )
    .await;
    let t = &rotation["plan"]["tuning"];
    let rotation_panels = &rotation["plan"]["notes_per_panel"];
    let used = ["panel_1", "panel_2", "panel_3"].iter().filter(|p| rotation_panels[**p].as_u64().unwrap_or(0) > 0).count();
    let glide = call(client, "play_midi_file", json!({"path": path, "start_s": 0, "end_s": 150, "dry_run": true})).await;
    let melody = call(client, "play_midi_file", json!({"path": path, "start_s": 660, "end_s": 900, "groups": {"panel_1": [3]}, "dry_run": true})).await;
    let m = &melody["plan"]["notes_per_panel"];
    let drone = call(
        client,
        "hold_beating_drone",
        json!({"notes": [{"panel": 3, "key": 48}, {"panel": 2, "key": 60}], "trim_panel": 2, "against_panel": 3, "tempo_bpm": 60,
            "throbs_per_beat": 1, "minutes": 5.46, "dry_run": true}),
    )
    .await;
    let c = &drone["coincidence"];
    vec![
        Row {
            task: "Thirty-Six Strings rotation dry run",
            rule: "60 chords, 264 notes, 7-limit, every panel used, no compromise".into(),
            measured: format!("{} chords, {} notes, limit {}, {} panels, {} compromises", t["chords"], rotation["plan"]["notes"], t["ji_limit"], used, t["compromises"]),
            pass: t["chords"] == 60 && rotation["plan"]["notes"] == 264 && t["ji_limit"] == 7 && used == 3 && t["compromises"] == 0,
        },
        Row {
            task: "Thirty-Six Strings glide, melody and pair",
            // 54 melody notes from 660 s; 71 from 600 s before the locked pair got a minute alone.
            rule: "glide 6 notes on all panels; melody 54 notes on LEFT only; pair 2:1 at 1 Hz, fits the governor".into(),
            measured: format!(
                "glide {}, melody {}, pair {}:{} at {} Hz, fits {}",
                glide["plan"]["notes_per_panel"], m, c["reference_partial"], c["trim_partial"], drone["target"]["hz"], drone["fits_governor"]
            ),
            pass: glide["plan"]["notes_per_panel"]["all_panels"] == 6
                && m["panel_1"] == 54
                && m["panel_2"] == 0
                && m["panel_3"] == 0
                && m["all_panels"] == 0
                && c["reference_partial"] == 2
                && c["trim_partial"] == 1
                && drone["target"]["hz"] == 1.0
                && drone["fits_governor"] == true,
        },
    ]
}

/// A fifth held to 90 BPM at two throbs a beat, planned: the 3:2 coincidence, 3 Hz, and the detune
/// the beat formula gives for it, with the ET fifth's 1.96 cents taken off FINE.
async fn drone_plan(client: &Client) -> Vec<Row> {
    let plan = call(
        client,
        "hold_beating_drone",
        json!({"notes": [{"panel": 1, "key": 60}, {"panel": 2, "key": 67}], "tempo_bpm": 90, "throbs_per_beat": 2, "dry_run": true}),
    )
    .await;
    let c = &plan["coincidence"];
    let partial = c["reference_partial_hz"].as_f64().unwrap_or(0.0);
    let key = 12.0 * (partial / 3.0 / 440.0).log2() + 69.0;
    let detune = 1200.0 * (1.0 + 3.0 / partial).log2();
    let fine = detune - (1200.0 * (2f64.powf(7.0 / 12.0) * 2.0 / 3.0).log2());
    let (got_detune, got_fine) = (plan["target"]["detune_cents"].as_f64().unwrap_or(0.0), plan["target"]["fine_cents_if_no_drift"].as_f64().unwrap_or(0.0));
    let (ten, cc) = (plan["step_sizes"]["fine_ten_bit"]["bpm"].as_f64().unwrap_or(9.0), plan["step_sizes"]["fine_cc"]["bpm"].as_f64().unwrap_or(0.0));
    vec![Row {
        task: "hold_beating_drone fifth at 90 BPM dry run",
        rule: "3:2 on an ET key, 3 Hz, detune and FINE within 0.01 cents of the beat formula, 10-bit step finer than CC".into(),
        measured: format!(
            "{}:{} at {partial:.2} Hz (key {key:.3}), {} Hz, detune {got_detune} for {detune:.3}, FINE {got_fine} for {fine:.3}, steps {ten} and {cc} BPM",
            c["reference_partial"], c["trim_partial"], plan["target"]["hz"]
        ),
        pass: c["reference_partial"] == 3
            && c["trim_partial"] == 2
            && (key - key.round()).abs() < 0.01
            && plan["target"]["hz"] == 3.0
            && (got_detune - detune).abs() < 0.01
            && (got_fine - fine).abs() < 0.01
            && ten < cc
            && plan["dry_run"] == true,
    }]
}

/// MG1 FM at 500 Hz on key 96 (C6, 1046.5 Hz at the default 8'), index 1, on a fake synth whose
/// synthetic input bends a sine exponentially by the rate and depth the curves give for the CCs it
/// received: the CC the MG1 curve gives for 500 Hz goes out, the take's sideband spacing is within
/// 0.5% of the rate that CC stands for, the reading is trusted with two orders or more, and the
/// patch change is one undo step.
async fn fm_sidebands() -> Vec<Row> {
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::codec::cc_to_unit;
    use std::sync::atomic::AtomicBool;
    const SR: u32 = 48_000;
    let fake = FakeSynth::new();
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    let connected = wait_until(|| engine.status().connection.is_connected(), 5000).await;
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("synthetic synth", 0, SR);
    w.push(&[0.0; 64]);
    hub.insert(Role::Synth, input);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (e, f, flag): (Arc<Engine>, FakeSynth, Arc<AtomicBool>) = (engine.clone(), fake.clone(), stop.clone());
    std::thread::spawn(move || {
        let sem = e.read(|s| s.semantic());
        let p = &sem.panels[0];
        let (mut rate_cc, mut depth_cc, mut on) = (unit_to_cc(p.mg1_freq), unit_to_cc(p.sg_mod_mg1), p.sg_mod_on);
        let (start, mut pushed, mut seen, mut lfo, mut phase) = (std::time::Instant::now(), 0u64, 0usize, 0.0f64, 0.0f64);
        let sr = f64::from(SR);
        while !flag.load(Ordering::SeqCst) {
            let received = f.received_since(seen);
            for m in received.iter().filter(|m| m.len() == 3 && m[0] == 0xB0) {
                match m[1] {
                    cc::panel::MG1_FREQ => rate_cc = m[2],
                    cc::panel::SG_MOD_MG1 => depth_cc = m[2],
                    cc::panel::SG_MOD_ON => on = m[2] >= 64,
                    _ => {}
                }
            }
            seen += received.len();
            let now_ms = ps3300_mcp::clock::unix_ms();
            let held = e.status().audition.filter(|a| a.until_ms >= now_ms && a.panel == Some(0));
            let due = (start.elapsed().as_secs_f64() * sr) as u64;
            while pushed < due {
                let mut block = [0.0f32; 64];
                if let Some(a) = &held {
                    let rate = curves::MG1_RATE.forward(f64::from(cc_to_unit(rate_cc))).value;
                    let cents = if on { curves::SG_MG1_DEPTH[0].forward(f64::from(cc_to_unit(depth_cc))).value } else { 0.0 };
                    let key = f32::from(a.notes[0]) - 12.0;
                    let fc = 440.0 * 2f64.powf((f64::from(key) - 69.0) / 12.0);
                    for s in block.iter_mut() {
                        lfo = (lfo + std::f64::consts::TAU * rate / sr) % std::f64::consts::TAU;
                        phase = (phase + std::f64::consts::TAU * fc * (cents * lfo.sin() / 1200.0).exp2() / sr) % std::f64::consts::TAU;
                        *s = (0.2 * phase.sin()) as f32;
                    }
                }
                w.push(&block);
                pushed += 64;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let dir = std::env::temp_dir().join(format!("ps3300-evals-fm-{}", std::process::id()));
    let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    let before = engine.read(|s| s.history.len().0);
    let v = call(&client, "explore_modulation", json!({"panel": 1, "rate_hz": 500.0, "keys": [96], "index": 1.0, "hold_ms": 2000})).await;
    stop.store(true, Ordering::SeqCst);
    let steps = engine.read(|s| s.history.len().0) - before;
    engine.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let want_cc = curves::MG1_RATE.quantize(curves::MG1_RATE.inverse_on_grid(500.0).knob).0;
    let note = &v["notes"][0];
    let (rate, spacing) = (v["set"]["rate_hz_at_cc"].as_f64().unwrap_or(0.0), note["sideband_spacing_hz"].as_f64().unwrap_or(0.0));
    let orders = note["sideband_levels_db_re_carrier"].as_array().map_or(0, Vec::len);
    vec![Row {
        task: "explore_modulation MG1 FM 500 Hz",
        rule: format!("CC {want_cc}, spacing within 0.5% of the CC's rate, trusted, 2+ orders, one undo step"),
        measured: format!(
            "CC {}, {spacing:.2} Hz for {rate:.2}, trusted {}, {orders} orders, {steps} undo steps, ratio {}",
            v["set"]["mg1_freq_cc"], note["trusted"], note["ratio"]["kind"]
        ),
        pass: connected
            && v["set"]["mg1_freq_cc"] == u64::from(want_cc)
            && rate > 0.0
            && (spacing - rate).abs() / rate < 0.005
            && note["trusted"] == true
            && orders >= 2
            && steps == 1,
    }]
}

/// The talkbox on a mic that plays the golden "ah" in real time: every panel's three bands end
/// within one step of the knobs the band laws give for the fixture's formants, and the result
/// times the pipeline from mic sample to CC sent.
async fn talkbox_on_the_vowel(dir: &std::path::Path) -> Vec<Row> {
    use ps3300_audio::{AudioHub, HubInput, Role, wav};
    use std::sync::atomic::AtomicBool;
    let fake = FakeSynth::new();
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    let (x, sr) = wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("Eval Mic", 0, sr);
    hub.insert(Role::Mic, input);
    hub.agent_record_mic.set_from_window(true);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let feeder = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let mut pushed = 0usize;
        while !flag.load(Ordering::SeqCst) {
            let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + 160;
            while pushed < due {
                let i = pushed % x.len();
                let n = 160.min(x.len() - i);
                w.push(&x[i..i + n]);
                pushed += n;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    wait_until(|| engine.status().connection.is_connected(), 3000).await;
    let before = engine.live_patch();
    let started = call(&client, "run_policy", json!({"factory": "talkbox", "duration_s": 1.5})).await;
    let id = started["job_id"].as_str().unwrap().to_string();
    let mut job = Value::Null;
    for _ in 0..300 {
        job = call(&client, "get_job", json!({"job_id": id})).await;
        if job["state"] == "done" || job["state"] == "failed" || job["state"] == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop.store(true, Ordering::SeqCst);
    let _ = feeder.join();
    // The run puts its fields back as it ends, so the bands it reached are read from its report:
    // each panel's output of band n by name ("P3 reso_1"), from rule fn, or fn_right, the rule
    // that carries RIGHT's band while the hiss rests it.
    let rules = job["result"]["content"]["rules"].as_array().cloned().unwrap_or_default();
    let mut rows: Vec<Row> = (0..3)
        .map(|band| {
            let (hz, _) = synthetic::AH[band];
            let want = i32::from(unit_to_cc(voice_map::reso_knob(band, hz).value));
            let ids = [format!("f{}", band + 1), format!("f{}_right", band + 1)];
            let got: Vec<i32> = (0..3)
                .map(|p| {
                    let name = format!("P{} reso_{}", p + 1, band + 1);
                    rules
                        .iter()
                        .filter(|r| ids.iter().any(|id| r["id"] == id.as_str()))
                        .flat_map(|r| r["outputs"].as_array().cloned().unwrap_or_default())
                        .find(|o| o["output"] == name.as_str())
                        .and_then(|o| o["last_cc"].as_i64())
                        .map_or(-1, |v| v as i32)
                })
                .collect();
            Row {
                task: "run_policy talkbox vowel_ah",
                rule: format!("reso_{} on panels 1 to 3 within 1 step of the F{} {hz} Hz knob ({want})", band + 1, band + 1),
                measured: format!("{got:?}"),
                pass: job["state"] == "done" && got.iter().all(|g| (g - want).abs() <= 1),
            }
        })
        .collect();
    let lat = &job["result"]["content"]["latency"]["pipeline"];
    let (samples, median) = (lat["samples"].as_u64().unwrap_or(0), lat["median_ms"].as_f64());
    rows.push(Row {
        task: "run_policy talkbox vowel_ah",
        rule: "mic sample to CC sent is timed, median under 40 ms".into(),
        measured: format!("{samples} CCs, median {} ms, p95 {} ms", lat["median_ms"], lat["p95_ms"]),
        pass: samples > 0 && median.is_some_and(|m| m < 40.0),
    });
    let moved: Vec<String> = engine.live_patch().diff(&before).map(|(t, c, _)| ps3300_core::policy::field_name(t, c)).collect();
    rows.push(Row {
        task: "run_policy talkbox vowel_ah",
        rule: "every field the run moved is back at its value from before the run".into(),
        measured: format!("moved after the run: {moved:?}"),
        pass: job["state"] == "done" && moved.is_empty(),
    });
    let _ = client.cancel().await;
    engine.shutdown();
    rows
}

/// Two factory presets rated through the client: the atlas stores Mellow Swell Brass's vibrato
/// as each panel's measured depth (steps 1, 3 and 2 of SG MG1 INTENSITY: 4, 21 and 12 cents in
/// reference/measured-response.md), and a physical range on CENTER finds it and not the UFO.
async fn atlas_by_physical_range(client: &Client) -> Vec<Row> {
    call(client, "load_preset", json!({"name": "Mellow Swell Brass"})).await;
    let rated = call(client, "rate_sound", json!({"rating": 5, "tags": ["lead", "swell"]})).await;
    call(client, "load_preset", json!({"name": "Classic UFO Hover FX"})).await;
    call(client, "rate_sound", json!({"rating": 2, "tags": ["fx"]})).await;
    let depth: Vec<f64> = (0..3).map(|p| rated["panels"][p]["physical"]["sg_mod_mg1_cents"].as_f64().unwrap_or(f64::NAN)).collect();
    let found = call(client, "query_atlas", json!({"ranges": [{"field": "sg_mod_mg1_cents", "min": 15.0, "max": 30.0, "panel": 2}], "include_knobs": false})).await;
    let names: Vec<String> = found["results"].as_array().into_iter().flatten().map(|r| r["patch_name"].as_str().unwrap_or_default().to_string()).collect();
    let tagged = call(client, "query_atlas", json!({"tags": ["Lead"], "min_rating": 4, "include_knobs": false})).await;
    vec![
        Row {
            task: "rate_sound Mellow Swell Brass",
            rule: "stored vibrato is each panel's measured depth: LEFT 4, CENTER 21, RIGHT 12 cents".into(),
            measured: format!("{depth:?}"),
            pass: depth == [4.0, 21.0, 12.0],
        },
        Row {
            task: "query_atlas by physical range",
            rule: "CENTER vibrato 15 to 30 cents finds Mellow Swell Brass alone; tag lead, rating 4 up, the same".into(),
            measured: format!("{names:?}, tagged {}", tagged["returned"]),
            pass: names == ["Mellow Swell Brass"] && tagged["returned"] == 1 && tagged["results"][0]["patch_name"] == "Mellow Swell Brass",
        },
    ]
}

/// A session recorded through the client while the synth input plays the golden saw_c3.wav: the
/// manifest holds the three calls in order, replay_session makes them again in the same order and
/// its take scores as the same note against the session's synth stem, and a manifest holding a
/// write_program_slot is refused before anything plays.
async fn session_replay(dir: &std::path::Path) -> Vec<Row> {
    use ps3300_audio::{AudioHub, HubInput, Role, wav};
    use std::sync::atomic::AtomicBool;
    let fake = FakeSynth::new();
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
    let (x, sr) = wav::read_mono(&fixtures::path("saw_c3.wav"), None).unwrap();
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("Eval Synth", 0, sr);
    hub.insert(Role::Synth, input);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let feeder = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let mut pushed = 0usize;
        while !flag.load(Ordering::SeqCst) {
            let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + 160;
            while pushed < due {
                let i = pushed % x.len();
                let n = 160.min(x.len() - i);
                w.push(&x[i..i + n]);
                pushed += n;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let server = Ps3300McpServer::with_hub(Some(dir), engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    wait_until(|| engine.status().connection.is_connected(), 3000).await;
    call(&client, "record_session", json!({"action": "start", "name": "eval_session"})).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    call(&client, "load_preset", json!({"name": "Mellow Swell Brass"})).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    call(&client, "apply_semantic_patch", json!({"patch_name": "Darker", "patch": {"all_panels": {"cutoff": 0.3}}})).await;
    call(&client, "play_trajectory", json!({"trajectory": {"name": "open", "duration_ms": 400, "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.6}}}]}})).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let stopped = call(&client, "record_session", json!({"action": "stop"})).await;
    let manifest_path = std::path::PathBuf::from(stopped["manifest"].as_str().unwrap_or_default());
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap_or_default()).unwrap_or(Value::Null);
    let events: Vec<(String, f64)> = manifest["events"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| (e["tool"].as_str().unwrap_or_default().to_string(), e["offset_s"].as_f64().unwrap_or(-1.0)))
        .collect();
    let tools: Vec<&str> = events.iter().map(|e| e.0.as_str()).collect();
    let synth_s = manifest["stems"][0]["seconds"].as_f64().unwrap_or(0.0);
    let duration = manifest["duration_s"].as_f64().unwrap_or(-1.0);
    let mut rows = vec![Row {
        task: "record_session on saw_c3",
        rule: "manifest holds load, patch, trajectory in order with rising offsets; synth stem lasts the session within 0.2 s".into(),
        measured: format!("{events:?}; stem {synth_s} s of {duration} s"),
        pass: tools == ["load_preset", "apply_semantic_patch", "play_trajectory"]
            && events.windows(2).all(|w| w[0].1 <= w[1].1)
            && events[0].1 >= 0.15
            && (synth_s - duration).abs() < 0.2,
    }];
    // Move the patch away from where the session ended, so a replay that sends nothing, or the
    // wrong patches, leaves a different patch than the manifest's end.
    call(&client, "apply_semantic_patch", json!({"patch_name": "Elsewhere", "patch": {"all_panels": {"cutoff": 0.1, "peak": 0.5}}})).await;
    let job = call(&client, "replay_session", json!({"name": "eval_session"})).await;
    let id = job["job_id"].as_str().unwrap_or_default().to_string();
    let mut done = Value::Null;
    for _ in 0..500 {
        done = call(&client, "get_job", json!({"job_id": id})).await;
        if done["state"] == "done" || done["state"] == "failed" || done["state"] == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rep = &done["result"]["content"];
    let replayed: Vec<&str> = rep["calls"].as_array().into_iter().flatten().map(|c| c["tool"].as_str().unwrap_or_default()).collect();
    let late: Vec<f64> = rep["calls"].as_array().into_iter().flatten().map(|c| c["late_ms"].as_f64().unwrap_or(f64::NAN)).collect();
    let cmp = &rep["comparison"];
    // The patch the replay left, in the manifest's shape, against the session's end patch.
    let now = engine.read(|s| s.semantic());
    let now = PartialSemanticPatch {
        all_panels: None,
        panel_1: Some(now.panels[0].to_partial()),
        panel_2: Some(now.panels[1].to_partial()),
        panel_3: Some(now.panels[2].to_partial()),
        mixer: Some(now.mixer.to_partial()),
    };
    let end: Option<PartialSemanticPatch> = serde_json::from_value(manifest["end_patch"].clone()).ok();
    let cutoffs = |p: &PartialSemanticPatch| [p.panel_1.as_ref(), p.panel_2.as_ref(), p.panel_3.as_ref()].map(|x| x.and_then(|x| x.cutoff));
    rows.push(Row {
        task: "replay_session on saw_c3",
        // The synthetic synth input loops the stem whatever the replay sends, so the take's score
        // checks the recording and scoring path only; the patch check is what sees the calls.
        rule: "same calls in order, each under 300 ms late; the patch left equals the session's end patch; take scored \
               against the stem (95% within half a semitone)"
            .into(),
        measured: format!(
            "{replayed:?}, late {late:?} ms, cutoffs {:?} for {:?}, {}% within",
            cutoffs(&now),
            end.as_ref().map(cutoffs),
            cmp["within_half_semitone_pct"]
        ),
        pass: done["state"] == "done"
            && replayed == tools
            && late.iter().all(|l| *l < 300.0)
            && end.as_ref() == Some(&now)
            && cmp["within_half_semitone_pct"].as_f64().is_some_and(|p| p >= 95.0),
    });
    let mut edited = manifest.clone();
    if let Some(list) = edited["events"].as_array_mut() {
        list.push(json!({"seq": 99, "tool": "write_program_slot", "session": "x", "offset_s": 0.5, "unix_ms": 0, "duration_ms": 0,
            "arguments": {"slot": "A-02", "confirm": "A-02"}, "is_error": false}));
    }
    let _ = std::fs::write(&manifest_path, serde_json::to_vec_pretty(&edited).unwrap());
    let before = engine.read(|s| s.history.recent_labels(1));
    let r = client
        .call_tool(CallToolRequestParams::new("replay_session").with_arguments(json!({"name": "eval_session"}).as_object().unwrap().clone()))
        .await
        .unwrap();
    let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
    let jobs = call(&client, "get_job", json!({})).await;
    rows.push(Row {
        task: "replay_session refuses a slot write",
        rule: "a manifest holding write_program_slot is refused; no new job, no edit".into(),
        measured: format!("refused {}, jobs {}", r.is_error == Some(true), jobs["jobs"].as_array().map_or(0, Vec::len)),
        pass: r.is_error == Some(true)
            && text.contains("never writes a program slot")
            && jobs["jobs"].as_array().map_or(0, Vec::len) == 1
            && engine.read(|s| s.history.recent_labels(1)) == before,
    });
    stop.store(true, Ordering::SeqCst);
    let _ = feeder.join();
    let _ = client.cancel().await;
    engine.shutdown();
    rows
}

/// A client that counts notifications/resources/updated.
#[derive(Clone, Default)]
struct Updates(Arc<std::sync::Mutex<usize>>);

impl rmcp::ClientHandler for Updates {
    async fn on_resource_updated(&self, _: rmcp::model::ResourceUpdatedNotificationParam, _: rmcp::service::NotificationContext<RoleClient>) {
        *self.0.lock().unwrap() += 1;
    }
}

/// The agent surface offline: every prompt and listed resource reads, a saved take reads back
/// as its bytes, a spectrogram and the analysis of its note, a take id that leads out of the
/// recordings jail is refused, and a live patch subscription hears an edit.
#[allow(deprecated)]
async fn prompts_and_resources(dir: &std::path::Path) -> Vec<Row> {
    use base64::Engine as _;
    use rmcp::model::{GetPromptRequestParams, ReadResourceRequestParams, SubscribeRequestParams};
    let recordings = dir.join("recordings");
    std::fs::create_dir_all(recordings.join("eval")).unwrap();
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let hub = Arc::new(ps3300_audio::AudioHub::new());
    let server = Ps3300McpServer::with_hub(Some(dir), engine.clone(), PresetLibrary::new(dir.join("presets")), hub.clone())
        .with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"));
    let (server_end, client_end) = tokio::io::duplex(1 << 22);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let updates = Updates::default();
    let client = updates.clone().serve(client_end).await.unwrap();
    let mut rows = Vec::new();

    let prompts = client.list_all_prompts().await.unwrap();
    let mut prompts_read = 0;
    for p in &prompts {
        let mut req = GetPromptRequestParams::new(p.name.clone());
        let args = match p.name.as_str() {
            "match_reference" => Some(json!({"reference_wav": fixture("saw_c3.wav"), "ref_start_s": "0.1", "ref_end_s": "1.0", "midi": "48"})),
            "patch_bay_session" => Some(json!({"goal": "MG1 of LEFT as vibrato on CENTER"})),
            "explore_the_unknown" => Some(json!({"panel": "2"})),
            _ => None,
        };
        req.arguments = args.map(|a| a.as_object().unwrap().clone());
        if client.get_prompt(req).await.is_ok_and(|r| !r.messages.is_empty()) {
            prompts_read += 1;
        }
    }
    let listed = client.list_all_resources().await.unwrap();
    let mut resources_read = 0;
    for r in &listed {
        if client.read_resource(ReadResourceRequestParams::new(r.uri.clone())).await.is_ok() {
            resources_read += 1;
        }
    }
    let templates = client.list_all_resource_templates().await.unwrap();
    rows.push(Row {
        task: "prompts and resources",
        rule: "5 prompts and 9 resources listed, each one read; 3 take templates".into(),
        measured: format!("{prompts_read} of {} prompts, {resources_read} of {} resources, {} templates", prompts.len(), listed.len(), templates.len()),
        pass: (prompts.len(), prompts_read, listed.len(), resources_read, templates.len()) == (5, 5, 9, 9, 3),
    });

    let wav = std::fs::read(fixtures::path("saw_c3.wav")).unwrap();
    std::fs::write(recordings.join("eval/saw_c3.wav"), &wav).unwrap();
    let read = |file: &str| client.read_resource(ReadResourceRequestParams::new(format!("ps3300://takes/eval%2Fsaw_c3/{file}")));
    // The fixture predates source metadata. The same client must be refused until approved.
    assert!(read("audio.wav").await.is_err());
    hub.agent_read_mic.set_from_window(true);
    let contents = |r: &rmcp::model::ReadResourceResult| serde_json::to_value(&r.contents[0]).unwrap();
    let audio = read("audio.wav").await.map(|r| contents(&r)).unwrap_or_default();
    let same = audio["blob"].as_str().and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()).is_some_and(|b| b == wav);
    let png = read("spectrogram.png").await.map(|r| contents(&r)).unwrap_or_default();
    let is_png = png["blob"].as_str().and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok()).is_some_and(|b| b.starts_with(b"\x89PNG"));
    let analysis: Value = read("analysis.json")
        .await
        .ok()
        .and_then(|r| contents(&r)["text"].as_str().and_then(|t| serde_json::from_str(t).ok()))
        .unwrap_or_default();
    rows.push(Row {
        task: "take resources on saw_c3",
        rule: "audio.wav is the file's bytes, spectrogram.png a PNG, analysis.json reads the note as C3".into(),
        measured: format!("bytes equal {same}, png {is_png}, median note {}", analysis["voice"]["median_note"]),
        pass: same && is_png && analysis["voice"]["median_note"] == "C3",
    });
    let r = client
        .call_tool(CallToolRequestParams::new("render_take").with_arguments(json!({"take": "eval/saw_c3"}).as_object().unwrap().clone()))
        .await
        .unwrap();
    let rendered: Value = r.content.first().and_then(|c| c.as_text()).and_then(|t| serde_json::from_str(&t.text).ok()).unwrap_or_default();
    let kept_png = std::fs::read(recordings.join("eval/saw_c3.spectrogram.png")).is_ok_and(|b| b.starts_with(b"\x89PNG"));
    let kept_json: Value = std::fs::read_to_string(recordings.join("eval/saw_c3.analysis.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let image = r.content.get(1).and_then(|c| c.as_image()).is_some_and(|i| i.mime_type == "image/png");
    rows.push(Row {
        task: "render_take on saw_c3",
        rule: "an image block, the PNG and the JSON written beside the take, the JSON the template's analysis".into(),
        measured: format!("image {image}, png kept {kept_png}, json equal {}, median note {}", kept_json == analysis, rendered["analysis"]["voice"]["median_note"]),
        pass: r.is_error != Some(true) && image && kept_png && kept_json == analysis && rendered["analysis"] == analysis,
    });
    std::fs::write(dir.join("secret.wav"), &wav).unwrap();
    let escape = client.read_resource(ReadResourceRequestParams::new("ps3300://takes/..%2Fsecret/audio.wav")).await;
    let message = escape.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
    rows.push(Row {
        task: "take id out of the jail",
        rule: "ps3300://takes/..%2Fsecret/audio.wav is refused as outside the allowed directories".into(),
        measured: if escape.is_ok() { "read".into() } else { "refused".into() },
        pass: escape.is_err() && message.contains("outside the allowed directories"),
    });

    client.subscribe(SubscribeRequestParams::new("ps3300://live/patch")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let quiet = *updates.0.lock().unwrap();
    let r = client
        .call_tool(
            CallToolRequestParams::new("apply_semantic_patch")
                .with_arguments(json!({"patch_name": "Subscribed", "patch": {"panel_1": {"cutoff": 0.4}}}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    let heard = wait_until(|| *updates.0.lock().unwrap() > quiet, 2000).await;
    rows.push(Row {
        task: "live patch subscription",
        rule: "no update while nothing changes; an apply_semantic_patch is notified within 2 s".into(),
        measured: format!("{quiet} while quiet, notified {heard}"),
        pass: quiet == 0 && heard && r.is_error != Some(true),
    });
    let _ = client.cancel().await;
    engine.shutdown();
    rows
}

/// set_microtuning's sounding report against the pot law's measured point (+50 sent sounded +52),
/// sent as asked and through the law, as dry runs.
async fn pot_law_report(client: &Client) -> Vec<Row> {
    let mut custom = vec![0.0; 12];
    custom[9] = 50.0;
    let ask = |law: bool| json!({"mode": "custom_cents", "custom_cents": custom, "panels": [1], "apply_pot_law": law, "dry_run": true});
    let plain = call(client, "set_microtuning", ask(false)).await;
    let lawful = call(client, "set_microtuning", ask(true)).await;
    let a = |v: &Value| v["panels"][0]["sounding_cents"][9].as_f64().unwrap_or(f64::NAN);
    vec![Row {
        task: "set_microtuning sounding_cents",
        rule: "A +50 sent as asked sounds +52 within a 7-bit step; through the pot law, +50".into(),
        measured: format!("as asked {:.2}, through the law {:.2}", a(&plain), a(&lawful)),
        pass: (a(&plain) - 52.0).abs() < 0.9 && (a(&lawful) - 50.0).abs() < 0.9,
    }]
}

/// The Phase 3 wiring a session sees, through the client on a fake synth: while record_session
/// records, a hold_beating_drone locks a unison on LEFT and CENTER at 60 BPM, and its pair's
/// drift entry names the session; the engine's servo status, which Stage Mode's servo line reads,
/// shows the running servo; after cancel_job, explore_modulation reads MG1 FM on LEFT; and the
/// manifest lists the drone and explore_modulation in order.
///
/// Two synthetic inputs: the synth input plays a sine on LEFT's auditioned key, bent by the MG1
/// rate and depth the fake synth last received (as in `fm_sidebands`), in real time; a second one,
/// named for the drone, plays the held unison eight times faster than real time with each
/// panel's FINE as received (CC or 41h dump) and a fixed bias per panel, 3 cents on LEFT and -9 on
/// CENTER, so the pair's drift is -12 cents (as in beat_tools' tests).
async fn drone_and_fm_in_a_session(dir: &std::path::Path) -> Vec<Row> {
    use ps3300_audio::analysis::midi_to_hz;
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::cc::panel::SG_FINE;
    use ps3300_core::codec::{cc_to_bipolar, cc_to_unit, ten_bit_to_bipolar};
    use ps3300_mcp::measure::sounding_offset;
    use ps3300_midi::{ProgramImage, sysex};
    use std::sync::atomic::AtomicBool;
    const FM_SR: u32 = 48_000;
    const DRONE_SR: u32 = 8000;
    const SPEED: f64 = 8.0;
    const BIAS: [f64; 3] = [3.0, -9.0, 0.0];
    let fake = FakeSynth::new();
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    engine.write(|s| s.limiter.speaker_saver = false);
    fake.set_edit_buffer(ProgramImage::from_patch(&engine.live_patch()));
    engine.device_inquiry();
    engine.request_current_dump();
    let answered = wait_until(
        || engine.status().capabilities.is_some() && engine.last_edit_buffer_dump().is_some() && engine.status().connection.is_connected(),
        5000,
    )
    .await;
    let sem = engine.read(|s| s.semantic());
    let key = (48.0 - sounding_offset(&sem, Some(0))).round() as u8;
    let hub = Arc::new(AudioHub::new());
    let (fm_input, mut fm_w) = HubInput::synthetic("synthetic synth", 0, FM_SR);
    let (drone_input, mut drone_w) = HubInput::synthetic("drone plant", 0, DRONE_SR);
    fm_w.push(&[0.0; 64]);
    drone_w.push(&[0.0; 64]);
    hub.insert(Role::Synth, fm_input);
    hub.insert(Role::Mic, drone_input);
    // The drone names an input of its own, which an agent may read only while recording is allowed.
    hub.agent_record_mic.set_from_window(true);
    let stop = Arc::new(AtomicBool::new(false));
    let (e, f, flag): (Arc<Engine>, FakeSynth, Arc<AtomicBool>) = (engine.clone(), fake.clone(), stop.clone());
    let plant = std::thread::spawn(move || {
        let p = &sem.panels[0];
        let (mut rate_cc, mut depth_cc, mut on) = (unit_to_cc(p.mg1_freq), unit_to_cc(p.sg_mod_mg1), p.sg_mod_on);
        let mut fine: [f64; 3] = std::array::from_fn(|i| f64::from(sem.panels[i].fine_cents));
        let (start, mut seen) = (std::time::Instant::now(), 0usize);
        let (mut fm_pushed, mut drone_pushed, mut lfo, mut fm_phase, mut phase) = (0u64, 0u64, 0.0f64, 0.0f64, [0.0f64; 2]);
        let tau = std::f64::consts::TAU;
        while !flag.load(Ordering::SeqCst) {
            let received = f.received_since(seen);
            for m in &received {
                if m.len() == 3 && m[0] & 0xF0 == 0xB0 && usize::from(m[0] & 0x0F) < 3 {
                    let ch = usize::from(m[0] & 0x0F);
                    match m[1] {
                        SG_FINE => fine[ch] = f64::from(cc_to_bipolar(m[2], 100.0)),
                        cc::panel::MG1_FREQ if ch == 0 => rate_cc = m[2],
                        cc::panel::SG_MOD_MG1 if ch == 0 => depth_cc = m[2],
                        cc::panel::SG_MOD_ON if ch == 0 => on = m[2] >= 64,
                        _ => {}
                    }
                } else if let Some((None, image)) = sysex::dump_image(m) {
                    for (q, x) in fine.iter_mut().enumerate() {
                        if let Some(v) = image.ten_bit(CcTarget::Panel(q as u8), SG_FINE) {
                            *x = f64::from(ten_bit_to_bipolar(v, 100.0));
                        }
                    }
                }
            }
            seen += received.len();
            let now_ms = ps3300_mcp::clock::unix_ms();
            let held = e.status().audition.filter(|a| a.until_ms >= now_ms);
            let elapsed = start.elapsed().as_secs_f64();
            let lone = held.as_ref().filter(|a| a.panel == Some(0) && a.notes.len() == 1);
            while fm_pushed < (elapsed * f64::from(FM_SR)) as u64 {
                let mut block = [0.0f32; 64];
                if let Some(a) = lone {
                    let rate = curves::MG1_RATE.forward(f64::from(cc_to_unit(rate_cc))).value;
                    let cents = if on { curves::SG_MG1_DEPTH[0].forward(f64::from(cc_to_unit(depth_cc))).value } else { 0.0 };
                    let fc = 440.0 * 2f64.powf((f64::from(a.notes[0]) - 12.0 - 69.0) / 12.0);
                    for s in block.iter_mut() {
                        lfo = (lfo + tau * rate / f64::from(FM_SR)) % tau;
                        fm_phase = (fm_phase + tau * fc * (cents * lfo.sin() / 1200.0).exp2() / f64::from(FM_SR)) % tau;
                        *s = (0.2 * fm_phase.sin()) as f32;
                    }
                }
                fm_w.push(&block);
                fm_pushed += 64;
            }
            // The drone sustains LEFT and CENTER together, so its audition names no one panel.
            let drone = held.is_some_and(|a| a.panel.is_none());
            while drone_pushed < (elapsed * f64::from(DRONE_SR) * SPEED) as u64 {
                let mut block = [0.0f32; 64];
                if drone {
                    for (q, ph) in phase.iter_mut().enumerate() {
                        let cents = f64::from(sem.panels[q].temperament_cents[usize::from(key % 12)]) + fine[q] + BIAS[q];
                        let f0 = f64::from(midi_to_hz(f32::from(key) + sounding_offset(&sem, Some(q)))) * (cents / 1200.0).exp2();
                        for s in block.iter_mut() {
                            *ph += tau * f0 / f64::from(DRONE_SR);
                            *s += (1..=4).map(|h| 0.08 / f64::from(h) * (*ph * f64::from(h)).sin()).sum::<f64>() as f32;
                        }
                    }
                }
                drone_w.push(&block);
                drone_pushed += 64;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let server = Ps3300McpServer::with_hub(Some(dir), engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    call(&client, "record_session", json!({"action": "start", "name": "eval_drone", "include_mic": false})).await;
    let called_ms = ps3300_mcp::clock::unix_ms();
    let drone = call(
        &client,
        "hold_beating_drone",
        json!({"notes": [{"panel": 1, "key": key}, {"panel": 2, "key": key}], "tempo_bpm": 60, "minutes": 2, "window_s": 4, "input_device": "drone plant"}),
    )
    .await;
    let id = drone["job_id"].as_str().unwrap_or_default().to_string();
    let mut live = Value::Null;
    for _ in 0..600 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        live = call(&client, "get_job", json!({"job_id": id})).await;
        if live["state"] != "running" || (live["live"]["locked"] == true && live["live"]["readings"].as_u64().unwrap_or(0) >= 12) {
            break;
        }
    }
    let servo = engine.servo_status();
    call(&client, "cancel_job", json!({"job_id": id})).await;
    let mut ended = Value::Null;
    for _ in 0..300 {
        ended = call(&client, "get_job", json!({"job_id": id})).await;
        if !matches!(ended["state"].as_str(), Some("running" | "cancelling")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let servo_after = engine.servo_status();
    let fm = call(&client, "explore_modulation", json!({"panel": 1, "rate_hz": 500.0, "keys": [96], "index": 1.0, "hold_ms": 2000})).await;
    let stopped = call(&client, "record_session", json!({"action": "stop"})).await;
    stop.store(true, Ordering::SeqCst);
    let _ = plant.join();
    let _ = client.cancel().await;
    engine.shutdown();

    let manifest_path = std::path::PathBuf::from(stopped["manifest"].as_str().unwrap_or_default());
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap_or_default()).unwrap_or(Value::Null);
    let tools: Vec<String> = manifest["events"].as_array().into_iter().flatten().map(|e| e["tool"].as_str().unwrap_or_default().to_string()).collect();
    let drone_args = manifest["events"].as_array().into_iter().flatten().find(|e| e["tool"] == "hold_beating_drone").map(|e| e["arguments"]["tempo_bpm"].clone());
    let drift: Vec<Value> = std::fs::read_dir(dir.join("profiles"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".drift.jsonl"))
        .flat_map(|e| std::fs::read_to_string(e.path()).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect::<Vec<_>>())
        .collect();
    let pairs: Vec<(String, Option<String>, f64)> = drift
        .iter()
        .filter(|d| d["source"] == "hold_beating_drone")
        .map(|d| (format!("{}/{}", d["pair"]["panel"], d["pair"]["against"]), d["session"].as_str().map(str::to_string), d["pair"]["cents"].as_f64().unwrap_or(f64::NAN)))
        .collect();
    let note = &fm["notes"][0];
    let (rate, spacing) = (fm["set"]["rate_hz_at_cc"].as_f64().unwrap_or(0.0), note["sideband_spacing_hz"].as_f64().unwrap_or(0.0));
    let order = |t: &str| tools.iter().position(|x| x == t);
    vec![
        Row {
            task: "session manifest: drone and explore_modulation",
            rule: "the manifest lists hold_beating_drone (its arguments kept) before explore_modulation; FM spacing within 0.5% of the rate".into(),
            measured: format!("{tools:?}, drone tempo_bpm {drone_args:?}, spacing {spacing:.2} Hz for {rate:.2}"),
            pass: answered
                && matches!((order("hold_beating_drone"), order("explore_modulation")), (Some(a), Some(b)) if a < b)
                && drone_args == Some(json!(60))
                && rate > 0.0
                && (spacing - rate).abs() / rate < 0.005,
        },
        Row {
            task: "drift entry names the session",
            rule: "a hold_beating_drone pair entry 2/1 (CENTER against LEFT) carries session eval_drone and the -12 cent bias within 0.5".into(),
            measured: format!("{pairs:?}; job {} locked {}", ended["state"], live["live"]["locked"]),
            pass: !pairs.is_empty() && pairs.iter().all(|(pair, session, cents)| pair == "2/1" && session.as_deref() == Some("eval_drone") && (cents - (BIAS[1] - BIAS[0])).abs() < 0.5),
        },
        Row {
            task: "Stage Mode servo status",
            rule: "while the drone holds, the engine's servo status is CENTER against LEFT at 1 Hz, locked, a reading beside it, started after the call, 120 s long; cleared at the stop".into(),
            measured: format!("{servo:?}; after the stop {servo_after:?}"),
            pass: servo.as_ref().is_some_and(|s| {
                (s.panel, s.against, s.target_hz, s.duration_ms) == (1, 0, 1.0, 120_000)
                    && s.locked
                    && s.beat_hz.is_some_and(|b| (b - 1.0).abs() < 0.1)
                    && s.started_ms >= called_ms
            }) && servo_after.is_none(),
        },
    ]
}

/// explore_region through the client on a fake synth whose synth input sounds the held key as
/// bright as LEFT's live CUTOFF makes it (harmonics 1 to 8 at 0.3/h through a two-pole low-pass at
/// the measured CUTOFF curve's frequency): five takes are stored with their descriptors, the
/// brightest cutoff reads the highest centroid, and query_atlas keeps the points in a cutoff_hz
/// range and leaves them out at min_rating 1.
async fn explore_region_into_the_atlas(dir: &std::path::Path) -> Vec<Row> {
    use ps3300_audio::analysis::midi_to_hz;
    use ps3300_audio::{AudioHub, HubInput, Role};
    use std::sync::atomic::AtomicBool;
    const SR: u32 = 16_000;
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(FakeSynth::new()), ..Default::default() });
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("synthetic synth", 0, SR);
    w.push(&[0.0; 64]);
    hub.insert(Role::Synth, input);
    let stop = Arc::new(AtomicBool::new(false));
    let (e, flag) = (engine.clone(), stop.clone());
    let plant = std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let (mut pushed, mut phase) = (0u64, 0.0f64);
        while !flag.load(Ordering::SeqCst) {
            while pushed < (start.elapsed().as_secs_f64() * f64::from(SR)) as u64 {
                let now_ms = ps3300_mcp::clock::unix_ms();
                let key = e.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now_ms)).and_then(|a| a.notes.first().copied());
                let mut block = [0.0f32; 64];
                if let Some(k) = key {
                    let f0 = f64::from(midi_to_hz(f32::from(k) - 12.0));
                    let fc = curves::CUTOFF.forward(f64::from(e.read(|s| s.semantic().panels[0].cutoff))).value;
                    let gains: Vec<f64> = (1..=8).map(|h| 0.3 / h as f64 / (1.0 + (h as f64 * f0 / fc).powi(4)).sqrt()).collect();
                    for s in block.iter_mut() {
                        phase += std::f64::consts::TAU * f0 / f64::from(SR);
                        *s = gains.iter().enumerate().map(|(i, g)| g * (phase * (i + 1) as f64).sin()).sum::<f64>() as f32;
                    }
                }
                w.push(&block);
                pushed += 64;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let server = Ps3300McpServer::with_hub(Some(dir), engine.clone(), PresetLibrary::new(dir.join("presets")), hub);
    let (server_end, client_end) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        if let Ok(s) = server.serve(server_end).await {
            let _ = s.waiting().await;
        }
    });
    let client: Client = ClientConfig::default().serve(client_end).await.unwrap();
    wait_until(|| engine.status().connection.is_connected(), 3000).await;
    let started = call(
        &client,
        "explore_region",
        json!({"params": [{"field": "all_panels.cutoff", "range": [0.0, 0.4]}], "radius": 0.3, "takes": 5, "hold_ms": 500, "name": "eval_sweep"}),
    )
    .await;
    let id = started["job_id"].as_str().unwrap_or_default().to_string();
    let mut job = Value::Null;
    for _ in 0..600 {
        job = call(&client, "get_job", json!({"job_id": id})).await;
        if !matches!(job["state"].as_str(), Some("running" | "cancelling")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = call(&client, "query_atlas", json!({"tags": ["explored", "eval_sweep"], "include_knobs": false, "limit": 100})).await;
    let points: Vec<(f64, f64)> = all["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| (r["panels"][0]["physical"]["cutoff_hz"].as_f64().unwrap_or(f64::NAN), r["explored"]["descriptors"]["centroid_hz"].as_f64().unwrap_or(f64::NAN)))
        .collect();
    let mut sorted = points.clone();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mid = sorted.get(2).map_or(f64::NAN, |p| p.0);
    let above = call(&client, "query_atlas", json!({"tags": ["explored"], "ranges": [{"field": "cutoff_hz", "min": mid}], "include_knobs": false})).await;
    let rated = call(&client, "query_atlas", json!({"min_rating": 1, "include_knobs": false})).await;
    stop.store(true, Ordering::SeqCst);
    let _ = plant.join();
    engine.shutdown();
    let brightest_is_brightest = sorted.len() == 5 && sorted.iter().all(|p| p.1 <= sorted[4].1) && sorted[4].1 > sorted[0].1 + 30.0;
    vec![
        Row {
            task: "explore_region stores each take",
            rule: "5 takes of a cutoff region stored in the atlas with rating 0 and tag explored; the highest cutoff_hz reads the highest centroid".into(),
            measured: format!("job {}, stored {}, (cutoff_hz, centroid_hz) {sorted:?}", job["state"], job["result"]["content"]["stored"]),
            pass: job["state"] == "done" && all["returned"] == 5 && all["results"].as_array().is_some_and(|r| r.iter().all(|x| x["rating"] == 0)) && brightest_is_brightest,
        },
        Row {
            task: "query_atlas over explored points",
            rule: "cutoff_hz from the third point up keeps the three points there; min_rating 1 keeps none".into(),
            measured: format!("{} kept at {mid} Hz up, {} at min_rating 1", above["returned"], rated["returned"]),
            pass: above["returned"] == 3 && rated["returned"] == 0,
        },
    ]
}

/// The pass table as the harness prints it.
fn table(rows: &[Row]) -> String {
    let width = |f: fn(&Row) -> &str| rows.iter().map(|r| f(r).len()).max().unwrap_or(0);
    let (wt, wr) = (width(|r| r.task), width(|r| &r.rule));
    let mut out = format!("{:<wt$}  {:<wr$}  {:<4}  measured\n", "task", "rule", "pass");
    for r in rows {
        out.push_str(&format!("{:<wt$}  {:<wr$}  {:<4}  {}\n", r.task, r.rule, if r.pass { "ok" } else { "FAIL" }, r.measured));
    }
    let failed = rows.iter().filter(|r| !r.pass).count();
    out.push_str(&format!("{} of {} passed\n", rows.len() - failed, rows.len()));
    out
}

/// Where a failed run leaves its table: under the target directory, so it outlives the terminal.
/// One of 889 workspace tests failed once in four runs on 2026-12-10 with its output gone.
fn failure_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("evals-failures")
}

/// The rows of a run so far. Dropped with a failed row, or while a task panics (a refused call,
/// an unwrap), it writes the table and the tasks done to a file under [`failure_path`], named by
/// the time, and says where on stderr.
struct Rows {
    rows: Vec<Row>,
    stage: &'static str,
    /// Where the file goes: [`failure_path`], or a directory of the harness's own test.
    dir: std::path::PathBuf,
}

impl Rows {
    fn write_failure(&self) -> Option<std::path::PathBuf> {
        let dir = &self.dir;
        std::fs::create_dir_all(dir).ok()?;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = dir.join(format!("evals-{at}.txt"));
        let why = if std::thread::panicking() { format!("panicked in {}", self.stage) } else { "a row failed".to_string() };
        std::fs::write(&path, format!("{why}\n\n{}", table(&self.rows))).ok()?;
        Some(path)
    }
}

impl Drop for Rows {
    fn drop(&mut self) {
        if (std::thread::panicking() || self.rows.iter().any(|r| !r.pass))
            && let Some(p) = self.write_failure()
        {
            eprintln!("evals: the table of this failed run is in {}", p.display());
        }
    }
}

/// A failed row writes the table to a file under the target directory, and so does a task that
/// panics; a passing run writes none. Seen failing with the write switched off: no file appeared
/// for a forced failed row.
#[test]
fn a_failed_run_leaves_its_table_in_a_file() {
    let dir = failure_path().join(format!("self-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let files = || -> Vec<std::path::PathBuf> { std::fs::read_dir(&dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default() };
    drop(Rows { rows: vec![Row { task: "forced", rule: "fails".into(), measured: "x".into(), pass: false }], stage: "forced", dir: dir.clone() });
    let written = files();
    assert_eq!(written.len(), 1, "{written:?}");
    let text = std::fs::read_to_string(&written[0]).unwrap();
    assert!(text.contains("forced") && text.contains("FAIL") && text.contains("0 of 1 passed"), "{text}");
    let _ = std::fs::remove_file(&written[0]);
    let d = dir.clone();
    let panicked = std::panic::catch_unwind(move || {
        let _rows = Rows { rows: vec![], stage: "a panicking task", dir: d };
        panic!("forced");
    });
    assert!(panicked.is_err());
    let written = files();
    assert_eq!(written.len(), 1, "{written:?}");
    assert!(std::fs::read_to_string(&written[0]).unwrap().contains("panicked in a panicking task"));
    drop(Rows { rows: vec![Row { task: "kept", rule: "passes".into(), measured: "x".into(), pass: true }], stage: "passing", dir: dir.clone() });
    assert_eq!(files().len(), 1, "a passing run writes nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn evals() {
    let dir = std::env::temp_dir().join(format!("ps3300-evals-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (_engine, client) = connect(&dir.join("voice")).await;
    let mut rows = Rows { rows: Vec::new(), stage: "connect", dir: failure_path() };
    // Each task names itself first, so a panic inside it is written with its name.
    macro_rules! task {
        ($name:literal, $run:expr) => {{
            rows.stage = $name;
            let got = $run;
            rows.rows.extend(got);
        }};
    }
    task!("vowel_to_resonators", vowel_to_resonators(&client).await);
    task!("vibrato_to_mg1", vibrato_to_mg1(&client).await);
    task!("swell_to_volume", swell_to_volume(&client).await);
    task!("atlas_by_physical_range", atlas_by_physical_range(&client).await);
    task!("search_beats_noise", search_beats_noise().await);
    task!("export_round_trip", export_round_trip(&dir).await);
    task!("ji_triad_pots", ji_triad_pots(&dir).await);
    task!("profile_corrected_load", profile_corrected_load(&dir).await);
    task!("fine_sweep_dumps", fine_sweep_dumps().await);
    task!("drone_plan", drone_plan(&client).await);
    task!("pot_law_report", pot_law_report(&client).await);
    task!("thirty_six_strings", thirty_six_strings(&client, &dir.join("voice/exports")).await);
    task!("fm_sidebands", fm_sidebands().await);
    task!("talkbox_on_the_vowel", talkbox_on_the_vowel(&dir.join("talkbox")).await);
    task!("session_replay", session_replay(&dir.join("session")).await);
    task!("prompts_and_resources", prompts_and_resources(&dir.join("surface")).await);
    task!("drone_and_fm_in_a_session", drone_and_fm_in_a_session(&dir.join("drone")).await);
    task!("explore_region_into_the_atlas", explore_region_into_the_atlas(&dir.join("region")).await);
    rows.stage = "the table";
    eprintln!("\n{}", table(&rows.rows));
    let failed = rows.rows.iter().filter(|r| !r.pass).count();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(failed, 0, "an eval failed; the table above names it, and so does the file under {}", failure_path().display());
}
