//! A place to rehearse a list of takes: the server the app builds, on a synth made of software, on a
//! loopback port that is never the app's. The runner that will play the list on the PS-3300 plays it
//! here first, over HTTP, and sees the refusals, the messages and the way back before a take is spent.
//!
//! It opens no MIDI port and no audio device. The engine has MIDI off and a [`FakeSynth`] in the
//! synth's place, the hub holds two inputs this file feeds (the sound model for the synth, silence for
//! the microphone), and everything that could open a device refuses. What the server writes goes under
//! the folder it is given.
//!
//! `REHEARSAL_DIR` names that folder. Two files appear in it: `port` with the port of `/mcp`, and
//! `hand` with the port of the person's part, one JSON request a line and one JSON answer each:
//!
//! - `{"do": "allow", "folder": DIR}`: Allow input folder, as the window's button does it.
//! - `{"do": "call", "muted": true}`: the window's Mute Call.
//! - `{"do": "read takes", "allowed": true}`: Read saved takes, in the window's settings.
//! - `{"do": "key", "note": 60, "on": true}`: a key on the synth's keyboard.
//! - `{"do": "knob", "panel": 1, "cc": 39, "value": 70}`: a knob on the synth.
//! - `{"do": "sent", "from": N}`: how many messages the synth had, and by kind from the N-th on.
//! - `{"do": "quit"}`: the synth's sound is kept in `edit-buffer`, which the next start holds again.
//!
//! What ends it: `quit`, or an hour ([`LONGEST`]) for a runner that died.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ps3300_audio::call::CallDevices;
use ps3300_audio::hub::{AudioHub, HubInput, Role};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::pot_law::{InUse, TABLE_PATH};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::settings::{self, Flags};
use ps3300_midi::{DemoEvent, Engine, EngineConfig, FakeSynth, ProgramImage};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::demo::{RATE, Sound};
use crate::server::Ps3300McpServer;
use crate::settings_tools::{Reach, SettingsHome, attach};

/// The app's own port, which this never serves on.
const THE_APPS_PORT: u16 = 3300;
const LONGEST: Duration = Duration::from_secs(3600);

/// The sound the "player" left on the synth: every control on a step of a control change, as the
/// visits ask for before they touch it.
fn players_sound() -> ProgramImage {
    let mut sound = HardwarePatch::default();
    for p in 0..3u8 {
        sound.set(CcTarget::Mixer, mixer::CH_ON[usize::from(p)], 127);
        sound.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 70 + p);
        sound.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 66 + p);
        sound.set(CcTarget::Panel(p), panel::EM_ATTACK, 20);
    }
    ProgramImage::from_patch(&sound)
}

/// Feed `sound`'s input from what the synth was sent, in step with the clock.
fn play(fake: FakeSynth, mut feed: ps3300_audio::hub::Writer) {
    let mut sound = Sound::new(RATE);
    if let Some(image) = fake.edit_buffer() {
        sound.take(DemoEvent::Patch(Box::new(image)));
    }
    let (start, mut done, mut read, mut buf) = (Instant::now(), 0u64, 0usize, Vec::new());
    loop {
        let new = fake.received_since(read);
        read += new.len();
        if new.iter().any(|m| !matches!(m[..], [s, ..] if s & 0xE0 == 0x80)) && let Some(image) = fake.edit_buffer() {
            sound.take(DemoEvent::Patch(Box::new(image)));
        }
        for m in &new {
            match m[..] {
                [s, note, velocity] if s & 0xE0 == 0x80 && s & 0x0F < 3 => {
                    let velocity = if s & 0xF0 == 0x90 { velocity } else { 0 };
                    sound.take(DemoEvent::Note { panel: s & 0x0F, note, velocity });
                }
                [s, cc @ (120 | 123), _] if s & 0xF0 == 0xB0 && s & 0x0F < 3 => sound.take(DemoEvent::AllOff { panel: s & 0x0F, at_once: cc == 120 }),
                _ => {}
            }
        }
        let due = (start.elapsed().as_secs_f64() * f64::from(RATE)) as u64;
        // At most a quarter of a second at a time, so that a slow machine still reads the notes in between.
        let frames = (due - done).min(u64::from(RATE) / 4);
        buf.resize(frames as usize, 0.0);
        sound.model.render(&mut buf);
        feed.push(&buf);
        done += frames;
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn silence(mut feed: ps3300_audio::hub::Writer) {
    let (start, mut done) = (Instant::now(), 0usize);
    loop {
        let due = (start.elapsed().as_secs_f64() * f64::from(RATE)) as usize;
        feed.push(&vec![0.0; due - done]);
        done = due;
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The server as the app builds it, on software, with all it writes under `dir`.
fn rig(dir: &Path) -> (Ps3300McpServer, FakeSynth, Arc<AudioHub>) {
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    let kept = std::fs::read(dir.join("edit-buffer")).ok().and_then(|b| ProgramImage::from_bytes(&b));
    let fake = FakeSynth::with_panel_response(kept.unwrap_or_else(players_sound));
    // A calibration is kept for the unit that says who it is.
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let table = InUse::read(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(TABLE_PATH));
    assert!(table.table(), "the pot table that ships: {:?}", table.error());
    let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), pot_law: table, ..Default::default() });
    let hub = Arc::new(AudioHub::new());
    // As at every start of the app.
    hub.set_call_private(true);
    let (synth, feed) = HubInput::synthetic("Rehearsal synth", 0, RATE);
    hub.insert(Role::Synth, synth);
    let sound = fake.clone();
    std::thread::spawn(move || play(sound, feed));
    let (mic, feed) = HubInput::synthetic("Rehearsal microphone", 0, RATE);
    hub.insert(Role::Mic, mic);
    std::thread::spawn(move || silence(feed));
    let presets = dir.join("presets");
    let reach = Reach {
        hub: hub.clone(),
        open: Arc::new(|_, _| Err("a rehearsal has no audio device to open".into())),
        list: Arc::new(Vec::new),
        presets: Arc::new(move |_| presets.clone()),
    };
    let home = SettingsHome::load(app.join(settings::FILE_NAME), &Flags::default(), reach);
    home.set_call_devices(Arc::new(CallDevices {
        list: Box::new(Vec::new),
        open: Box::new(|_, _, _, _| Err("a rehearsal has no output to play to".into())),
        watch: false,
        installed: || false,
        default: || None,
    }));
    attach(&engine, home.clone());
    let server = Ps3300McpServer::with_hub(Some(&app), engine, home.library(), hub.clone())
        .with_capture_jail(SaveJail::new("save_wav", Some(app.join("recordings")), vec![]).require_extension("wav"))
        .with_export_jail(SaveJail::new("save_mid", Some(app.join("exports")), vec![]).require_extension("mid"));
    (server, fake, hub)
}

/// One thing the person does.
fn hand(ask: &Value, fake: &FakeSynth, hub: &AudioHub) -> Result<Value, String> {
    let number = |k: &str| ask[k].as_u64().and_then(|v| u8::try_from(v).ok()).filter(|v| *v < 128).ok_or(format!("{k} is a number under 128"));
    match ask["do"].as_str().unwrap_or_default() {
        "allow" => hub.set_agent_input_from_window(ask["folder"].as_str().map(Path::new)).map(|()| json!({"ok": true})),
        "call" => {
            hub.set_call_private(ask["muted"].as_bool().unwrap_or(true));
            Ok(json!({"ok": true}))
        }
        "read takes" => {
            hub.agent_read_mic.set_from_window(ask["allowed"].as_bool().unwrap_or(true));
            Ok(json!({"ok": true}))
        }
        "key" => {
            fake.play_key(number("note")?, ask["on"].as_bool().unwrap_or(true));
            Ok(json!({"ok": true}))
        }
        "knob" => {
            let p = number("panel")?.checked_sub(1).filter(|p| *p < 3).ok_or("panel is 1 to 3")?;
            fake.turn_knob(p, number("cc")?, number("value")?);
            Ok(json!({"ok": true}))
        }
        "sent" => {
            let new = fake.received_since(ask["from"].as_u64().unwrap_or(0) as usize);
            let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
            for m in &new {
                *kinds.entry(match m[..] {
                    [s, _, v] if s & 0xF0 == 0x90 && v > 0 => "note on",
                    [s, ..] if s & 0xE0 == 0x80 => "note off",
                    [s, ..] if s & 0xF0 == 0xB0 => "control",
                    [0xF0, ..] => "exclusive",
                    _ => "other",
                }).or_default() += 1;
            }
            Ok(json!({"count": fake.received_since(0).len(), "kinds": kinds}))
        }
        other => Err(format!("nobody does {other:?}")),
    }
}

/// Answer the runner's requests on one connection. True when it asked to quit.
fn attend(stream: TcpStream, fake: &FakeSynth, hub: &AudioHub) -> std::io::Result<bool> {
    let mut answers = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let ask: Value = serde_json::from_str(&line?).unwrap_or_default();
        let quit = ask["do"] == "quit";
        let answer = if quit { json!({"ok": true}) } else { hand(&ask, fake, hub).unwrap_or_else(|e| json!({"error": e})) };
        writeln!(answers, "{answer}")?;
        if quit {
            return Ok(true);
        }
    }
    Ok(false)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a place to rehearse takes in, held open by a runner: set REHEARSAL_DIR"]
async fn a_place_to_rehearse_takes_in() {
    let dir = PathBuf::from(std::env::var_os("REHEARSAL_DIR").expect("REHEARSAL_DIR names the folder it may write in"));
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).init();
    let (server, fake, hub) = rig(&dir);
    let engine = server.engine().clone();
    // With no TEMPERAMENT pot on a step of a control change the app cannot read the mode, and it goes
    // on with the one it was set to. So does this.
    let (start, connected) = (Instant::now(), || engine.status().connection.is_connected());
    while !(connected() && (engine.status().mode_detected || start.elapsed() > Duration::from_secs(3))) {
        assert!(start.elapsed() < Duration::from_secs(20), "the engine did not connect to the software synth");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mcp = crate::http::bind(0).await.unwrap();
    let port = mcp.local_addr().unwrap().port();
    assert_ne!(port, THE_APPS_PORT);
    let ct = CancellationToken::new();
    let served = tokio::spawn(crate::http::serve(server, mcp, ct.clone()));
    let person = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let hand_port = person.local_addr().unwrap().port();
    std::fs::write(dir.join("hand"), hand_port.to_string()).unwrap();
    std::fs::write(dir.join("port"), port.to_string()).unwrap();
    let synth = fake.clone();
    let asked = tokio::task::spawn_blocking(move || person.incoming().any(|s| s.and_then(|s| attend(s, &synth, &hub)).unwrap_or(false)));
    let quit = tokio::time::timeout(LONGEST, asked).await;
    if let Some(image) = fake.edit_buffer() {
        std::fs::write(dir.join("edit-buffer"), image.as_bytes()).unwrap();
    }
    ct.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), served).await;
    engine.shutdown();
    if quit.is_err() {
        // The thread that waits for the runner would keep the process open.
        tracing::error!("nobody quit within an hour");
        std::process::exit(1);
    }
}
