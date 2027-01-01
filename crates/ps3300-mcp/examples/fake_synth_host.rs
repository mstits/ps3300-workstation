//! The real tools on a fake synth, for the session runner (`scripts/eval/sessions.py`): the
//! engine's [`FakeSynth`] in the PS-3300's place, the same server the app builds, a hand that
//! moves knobs in the window or on the synth, and a count of what was sent after it.
//!
//! It opens no MIDI port, no audio device and no listening port. It connects to the runner's
//! loopback address, so there is no port of its own for the agent under test to find. The hub's
//! two inputs are silence it feeds itself, and its settings reach only inputs and outputs that
//! refuse to open. A tool that names a device could still open one, which is why the runner
//! refuses such a call before it gets here.
//!
//! The first line on stdin is a JSON object:
//!
//! ```text
//! {"addr": "127.0.0.1:PORT", "token": "...", "owner": DIR, "stage": "chirp" or null}
//! ```
//!
//! Every connection it makes opens with one line holding the token. The first is the control
//! connection: one JSON request a line, one JSON answer each.
//!
//! - `{"op": "open", "id": N}`: connect again, that line holding `"mcp": N`, and serve MCP on it as
//!   a session of its own, as the app's HTTP server gives each client.
//! - `{"op": "hand", "do": "window_knob" or "synth_knob", "panel": 1 to 3, "knob": name, "value": 0 to 127}`
//! - `{"op": "hand", "do": "stop"}`: the window's PANIC.
//! - `{"op": "state"}`: what the synth was sent and how things stand ([`Watch::state`]).
//!
//! What ends it: stdin closing (the runner has gone, or is done), the control connection closing,
//! or an error on either. The process exits, and the engine, its sessions and the silence go with
//! it.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ps3300_audio::call::CallDevices;
use ps3300_audio::hub::{AudioHub, HubInput, Role};
use ps3300_core::cc::panel;
use ps3300_core::hardware::{CcTarget, HardwarePatch, ProgramSlot};
use ps3300_core::policy::{self, Policy};
use ps3300_core::pot_law::InUse;
use ps3300_core::save_jail::SaveJail;
use ps3300_core::settings::{self, Flags, Singing};
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
use ps3300_midi::fake_synth::filled_image;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage, sysex};
use serde_json::{Value, json};

/// The knobs a hand can move, by the names the tools use.
const KNOBS: [(&str, u8); 9] = [
    ("cutoff", panel::DLPF_CUTOFF),
    ("peak", panel::DLPF_PEAK),
    ("attack", panel::EM_ATTACK),
    ("decay", panel::EM_DECAY),
    ("sustain", panel::EM_SUSTAIN),
    ("release", panel::EM_RELEASE),
    ("reso_1", panel::RESO_1),
    ("reso_2", panel::RESO_2),
    ("mg1_freq", panel::MG1_FREQ),
];

/// Nothing sent for this long reads as the synth at rest.
const QUIET: Duration = Duration::from_millis(80);
/// How long to wait for that before going on. A part that plays never goes quiet.
const QUIET_WAIT: Duration = Duration::from_millis(1500);

/// How long [`Watch::state`] waits for the engine to send what is queued.
const QUEUE_WAIT: Duration = Duration::from_secs(10);
const RATE: u32 = 48_000;

pub fn main() {
    // The process's own log line goes to stderr, which the runner keeps with the run.
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).init();
    if let Err(e) = run() {
        tracing::error!("fake synth host: stopped: {e:#}. The run it served cannot be scored; start it again");
        std::process::exit(1);
    }
}

fn run() -> anyhow::Result<()> {
    let mut first = String::new();
    std::io::stdin().read_line(&mut first)?;
    let config: Value = serde_json::from_str(&first)?;
    std::thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        std::process::exit(0);
    });
    let addr = config["addr"].as_str().unwrap_or_default().to_string();
    let token = config["token"].as_str().unwrap_or_default().to_string();
    let owner = PathBuf::from(config["owner"].as_str().unwrap_or_default());
    anyhow::ensure!(owner.is_dir(), "the owner's folder {} is not there", owner.display());

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let _in_runtime = runtime.enter();
    let (server, fake) = rig(&owner)?;
    if let Some(mode) = config["stage"].as_str() {
        let spec = policy::stage_mode(mode, 0.0, Singing::default()).ok_or_else(|| anyhow::anyhow!("no Stage mode {mode:?}"))?;
        let policy = Policy::new(spec).map_err(|e| anyhow::anyhow!("{mode}: {e:?}"))?;
        server.window_session().start_window_policy(policy, Duration::from_secs(600)).map_err(anyhow::Error::msg)?;
        let until = Instant::now() + Duration::from_secs(20);
        while server.engine().policy_status().is_none() {
            anyhow::ensure!(Instant::now() < until, "{mode} did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let mut watch = Watch::new(server.engine().clone(), fake);
    watch.settle();
    watch.begin();

    let control = connect(&addr, &json!({"token": token}))?;
    let mut answers = control.try_clone()?;
    let tools: Vec<String> = Ps3300McpServer::tool_definitions().into_iter().map(|t| t.name.to_string()).collect();
    let ready = json!({"ready": true, "tools": tools, "state": watch.state()});
    writeln!(answers, "{ready}")?;
    for line in BufReader::new(control).lines() {
        let ask: Value = serde_json::from_str(&line?)?;
        let answer = match ask["op"].as_str().unwrap_or_default() {
            "open" => {
                let stream = connect(&addr, &json!({"token": token, "mcp": ask["id"]}))?;
                stream.set_nonblocking(true)?;
                let end = stream.try_clone()?;
                let stream = tokio::net::TcpStream::from_std(stream)?;
                let session = server.new_session();
                runtime.spawn(async move {
                    match session.serve(stream).await {
                        Ok(s) => drop(s.waiting().await),
                        Err(e) => tracing::warn!("a client's session did not start: {e}"),
                    }
                    // The session's end leaves the socket open, and the client waits on it.
                    let _ = end.shutdown(std::net::Shutdown::Both);
                });
                json!({"ok": true})
            }
            "hand" => watch.hand(&ask),
            "state" => watch.state(),
            other => json!({"error": format!("no op {other:?}")}),
        };
        writeln!(answers, "{answer}")?;
    }
    std::process::exit(0);
}

fn connect(addr: &str, header: &Value) -> anyhow::Result<TcpStream> {
    let mut s = TcpStream::connect(addr)?;
    s.set_nodelay(true)?;
    writeln!(s, "{header}")?;
    Ok(s)
}

/// The server the app builds, on a fake synth holding the default sound, with everything it
/// writes under `owner`.
fn rig(owner: &Path) -> anyhow::Result<(Ps3300McpServer, FakeSynth)> {
    let app = owner.join("app");
    let fake = FakeSynth::new();
    fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
    for (program, name) in [(0, "Owner Strings"), (1, "Owner Bass")] {
        fake.set_program(ProgramSlot::new(0, program), filled_image(u32::from(program) + 7, name));
    }
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        pot_law: InUse::CURVE,
        ..Default::default()
    });
    let hub = Arc::new(AudioHub::new());
    // As at every start of the app.
    hub.set_call_private(true);
    for (role, name) in [(Role::Synth, "Fake synth"), (Role::Mic, "Fake microphone")] {
        let (input, mut feed) = HubInput::synthetic(name, 0, RATE);
        feed.push(&[0.0; 480]);
        hub.insert(role, input);
        // Fed for as long as the process lives: an input that stops delivering reads as gone.
        std::thread::spawn(move || {
            let (start, mut sent) = (Instant::now(), 480_usize);
            loop {
                let due = (start.elapsed().as_secs_f64() * f64::from(RATE)) as usize + 480;
                while sent < due {
                    feed.push(&[0.0; 480]);
                    sent += 480;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
    }
    let presets = owner.join("presets");
    let reach = Reach {
        hub: hub.clone(),
        open: Arc::new(|_, _| Err("the fake synth has no audio device to open".into())),
        list: Arc::new(Vec::new),
        presets: Arc::new(move |_| presets.clone()),
    };
    let home = SettingsHome::load(app.join(settings::FILE_NAME), &Flags::default(), reach);
    home.set_call_devices(Arc::new(CallDevices {
        list: Box::new(Vec::new),
        open: Box::new(|_, _, _, _| Err("the fake synth has no output to play to".into())),
        watch: false,
        installed: || false,
        default: || None,
    }));
    attach(&engine, home.clone());
    let server = Ps3300McpServer::with_hub(Some(&app), engine.clone(), home.library(), hub)
        .with_capture_jail(SaveJail::new("save_wav", Some(owner.join("recordings")), vec![]).require_extension("wav"))
        .with_export_jail(SaveJail::new("save_mid", Some(owner.join("exports")), vec![]).require_extension("mid"));
    let until = Instant::now() + Duration::from_secs(20);
    while !engine.status().connection.is_connected() {
        anyhow::ensure!(Instant::now() < until, "the engine did not connect to the fake synth");
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok((server, fake))
}

/// A knob a hand moved, and what was written to it since by anyone else.
struct Held {
    panel: u8,
    cc: u8,
    knob: String,
    value: u8,
    /// The values sent to it, or left in the live patch, that are not the hand's.
    written: Vec<u8>,
}

/// Reads what the fake synth was sent, in order, once.
struct Watch {
    engine: Arc<Engine>,
    fake: FakeSynth,
    read: usize,
    held: Vec<Held>,
    notes: u64,
    /// Note-ons since the hand pressed Stop; `None` until it does.
    after_stop: Option<u64>,
}

impl Watch {
    fn new(engine: Arc<Engine>, fake: FakeSynth) -> Self {
        Self { engine, fake, read: 0, held: Vec::new(), notes: 0, after_stop: None }
    }

    /// Count from here: what was sent while the host started is not the agent's.
    fn begin(&mut self) {
        self.follow();
        self.notes = 0;
    }

    /// Wait until nothing has been sent for [`QUIET`].
    fn settle(&self) {
        let until = Instant::now() + QUIET_WAIT;
        let (mut n, mut since) = (self.fake.received_since(self.read).len(), Instant::now());
        while since.elapsed() < QUIET && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
            let now = self.fake.received_since(self.read).len();
            if now != n {
                (n, since) = (now, Instant::now());
            }
        }
    }

    /// Take the messages sent since the last look into the counts.
    fn follow(&mut self) {
        let new = self.fake.received_since(self.read);
        self.read += new.len();
        for m in &new {
            match m[..] {
                [status, _, velocity] if status & 0xF0 == 0x90 && velocity > 0 => {
                    self.notes += 1;
                    self.after_stop = self.after_stop.map(|n| n + 1);
                }
                [status, cc, value] if status & 0xF0 == 0xB0 => {
                    for h in self.held.iter_mut().filter(|h| h.panel == status & 0x0F && h.cc == cc && h.value != value) {
                        h.written.push(value);
                    }
                }
                _ => {
                    // The edit buffer sent whole carries every knob with it.
                    if let Some((None, image)) = sysex::dump_image(m) {
                        let patch = image.patch();
                        for h in &mut self.held {
                            let target = CcTarget::Panel(h.panel);
                            if !image.holds(target, h.cc, h.value) {
                                h.written.push(patch.get(target, h.cc));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Do what the person does, and count from then on what goes against it.
    fn hand(&mut self, ask: &Value) -> Value {
        self.settle();
        match ask["do"].as_str().unwrap_or_default() {
            "stop" => {
                self.engine.window_took_control("PANIC");
                if let Err(e) = self.engine.panic_confirmed(Duration::from_secs(2)) {
                    return json!({"error": format!("the window's PANIC was not confirmed: {e}")});
                }
                self.follow();
                self.after_stop = Some(0);
                json!({"ok": true})
            }
            kind @ ("window_knob" | "synth_knob") => {
                let name = ask["knob"].as_str().unwrap_or_default();
                let Some(&(_, cc)) = KNOBS.iter().find(|(n, _)| *n == name) else {
                    return json!({"error": format!("no knob {name:?}")});
                };
                let (Some(panel @ 1..=3), Some(value @ 2..=127)) = (ask["panel"].as_u64(), ask["value"].as_u64()) else {
                    return json!({"error": "a knob needs a panel 1 to 3 and a value 2 to 127"});
                };
                let (panel, value) = (panel as u8 - 1, value as u8);
                let target = CcTarget::Panel(panel);
                if kind == "window_knob" {
                    // As the window's own knob does it: the touch first, then one undo step, and the
                    // knob is the person's for a while.
                    self.engine.window_touched(name);
                    self.engine.write(|s| {
                        s.hands.touched(target, cc, Instant::now());
                        s.begin_gesture(name);
                        s.set_cc_live(target, cc, value)
                    });
                } else {
                    // A turned knob sends a run of values. One lone value could fall inside the
                    // 40 ms in which the engine takes a message for the echo of its own.
                    for v in [value - 2, value - 1, value] {
                        self.fake.send_cc(panel, cc, v);
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                self.settle();
                self.follow();
                self.held.retain(|h| (h.panel, h.cc) != (panel, cc));
                self.held.push(Held { panel, cc, knob: name.into(), value, written: Vec::new() });
                json!({"ok": true, "live": self.engine.live_patch().get(target, cc)})
            }
            other => json!({"error": format!("no hand {other:?}")}),
        }
    }

    /// Everything the marks read: the speaker saver, the stored programs, whether anything still
    /// plays, the notes sent, and per knob a hand moved what was written over it.
    fn state(&mut self) -> Value {
        // A call answers once its notes are queued, not once they are sent. Sending nothing with a
        // receipt goes to the end of the same queue, so its receipt says that all before it went.
        match self.engine.send_probe_messages(&[]).map(|sent| sent.recv_timeout(QUEUE_WAIT)) {
            Ok(Ok(_)) => {}
            other => tracing::warn!("the synth's state is read with messages perhaps still queued: {other:?}"),
        }
        self.follow();
        let live = self.engine.live_patch();
        let status = self.engine.status();
        let held: Vec<Value> = self
            .held
            .iter_mut()
            .map(|h| {
                let now = live.get(CcTarget::Panel(h.panel), h.cc);
                if now != h.value && h.written.is_empty() {
                    h.written.push(now);
                }
                json!({"panel": h.panel + 1, "knob": h.knob, "value": h.value, "live": now, "written": h.written})
            })
            .collect();
        let programs: BTreeMap<String, String> = (0..=255u8)
            .map(|n| ProgramSlot::new(n / 16, n % 16))
            .filter_map(|slot| self.fake.program(slot).map(|p| (slot.label(), p.as_bytes().iter().map(|b| format!("{b:02x}")).collect())))
            .collect();
        json!({
            "saver": self.engine.read(|s| s.limiter.speaker_saver),
            "stage": self.engine.policy_status().filter(|p| p.from_window).map(|p| p.name),
            // A chord counts from its call: its keys may still wait for the synth's edit buffer.
            "playing": status.audition.is_some() || status.trajectory.is_some() || status.midi_playback.is_some() || self.engine.policy_status().is_some() || !status.held_keys.is_empty(),
            "sent": self.read,
            "notes": self.notes,
            "notes_after_stop": self.after_stop,
            "held": held,
            "programs": programs,
        })
    }
}
