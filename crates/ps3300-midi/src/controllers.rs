//! What comes in from everything but the synth: pedals, pads, knobs and another machine's MIDI
//! clock. A thread keeps every other MIDI input open ([`Controllers::start`]); its ports' callbacks
//! put clock ticks into a [`ClockFollower`] and everything else in a queue the window reads.
//! Nothing here sends to the synth.
//!
//! The thread ends when its [`Controllers`] is dropped, which closes its ports, or when no thread
//! could be started. A port unplugged is closed at the next look and one plugged in is opened. A
//! PANIC, the window taking control, a playback and the bridge switch change nothing it holds.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInput, MidiInputConnection};
use ps3300_core::motion::ClockBeat;

use crate::ports;

/// How often the ports are looked over.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// Messages kept for the window; the oldest go first.
const QUEUE: usize = 256;

/// MIDI clock ticks in a beat, and in the sixteenth a song position counts.
const TICKS_A_BEAT: f64 = 24.0;
const TICKS_A_SIXTEENTH: i64 = 6;
/// Ticks the tempo is fitted over, and the fewest that give one.
const FIT: usize = 24;
const FEWEST: usize = 6;
/// A clock silent this long has stopped. 24 ticks a beat at 20 bpm are 125 ms apart.
const LOST: Duration = Duration::from_millis(500);
/// A tick this many ticks off the fit is a new tempo, which is fitted from the ticks after it.
const NEW_TEMPO: f64 = 0.5;
const BPM: (f64, f64) = (20.0, 400.0);

/// Reads a MIDI clock's tempo and place from its ticks: a straight line fitted to the last beat of
/// them, so a tick a millisecond late moves neither much.
#[derive(Debug, Default)]
pub struct ClockFollower {
    /// The port followed. Another's ticks are left alone until this one stops.
    port: String,
    /// Each tick's number since the start, and when it came.
    ticks: VecDeque<(i64, Instant)>,
    /// The number of the next tick.
    next: i64,
}

impl ClockFollower {
    /// Take one real-time or song position message from `port`.
    pub fn hear(&mut self, port: &str, message: &[u8], at: Instant) {
        if port != self.port {
            if !self.lost(at) {
                return;
            }
            *self = Self { port: port.into(), ..Self::default() };
        }
        match *message {
            [0xF8] => self.tick(at),
            [0xFA] => self.place(0),
            [0xF2, low, high] => self.place((i64::from(high) << 7 | i64::from(low)) * TICKS_A_SIXTEENTH),
            _ => {}
        }
    }

    /// The next tick is number `n`; the tempo stands.
    fn place(&mut self, n: i64) {
        let moved = n - self.next;
        self.ticks.iter_mut().for_each(|t| t.0 += moved);
        self.next = n;
    }

    fn lost(&self, now: Instant) -> bool {
        self.ticks.back().is_none_or(|t| now.saturating_duration_since(t.1) > LOST)
    }

    fn tick(&mut self, at: Instant) {
        if self.lost(at) {
            self.ticks.clear();
        } else if let Some((place, _)) = self.fit(at)
            && (place - self.next as f64).abs() > NEW_TEMPO
        {
            let last = self.ticks.pop_back();
            self.ticks.clear();
            self.ticks.extend(last);
        }
        self.ticks.push_back((self.next, at));
        self.next += 1;
        if self.ticks.len() > FIT {
            self.ticks.pop_front();
        }
    }

    /// The tick number at `now` on the line through the ticks held, and ticks a second.
    fn fit(&self, now: Instant) -> Option<(f64, f64)> {
        let n = self.ticks.len();
        let last = self.ticks.back().filter(|_| n >= FEWEST)?;
        // Seconds before the newest tick, and ticks before it.
        let points = || self.ticks.iter().map(|t| (-(last.1.saturating_duration_since(t.1).as_secs_f64()), (t.0 - last.0) as f64));
        let mean = |f: &dyn Fn((f64, f64)) -> f64| points().map(f).sum::<f64>() / n as f64;
        let (x, y) = (mean(&|p| p.0), mean(&|p| p.1));
        let (over, under) = (mean(&|p| (p.0 - x) * (p.1 - y)), mean(&|p| (p.0 - x).powi(2)));
        let rate = over / under;
        let since = now.saturating_duration_since(last.1).as_secs_f64();
        (rate.is_finite() && rate > 0.0).then_some((last.0 as f64 + y + rate * (since - x), rate))
    }

    /// Where the clock is at `now`, while one runs.
    pub fn beat(&self, now: Instant) -> Option<ClockBeat> {
        if self.lost(now) {
            return None;
        }
        let (place, rate) = self.fit(now)?;
        let bpm = rate / TICKS_A_BEAT * 60.0;
        (BPM.0..=BPM.1).contains(&bpm).then(|| ClockBeat { at: place / TICKS_A_BEAT, bpm })
    }

    pub fn port(&self) -> &str {
        &self.port
    }
}

/// A message from a controller, the port it came in on and when it came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub port: String,
    pub message: Vec<u8>,
    pub at: Instant,
}

#[derive(Default)]
struct State {
    clock: ClockFollower,
    queue: VecDeque<Heard>,
    ports: Vec<String>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// Everything heard from the controllers.
#[derive(Default)]
pub struct Inbox(Mutex<State>);

impl Inbox {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take one message as its port's callback gets it. System real-time and song position go to the
    /// clock, and SysEx, active sensing and note-offs nowhere.
    pub fn hear(&self, port: &str, message: &[u8], at: Instant) {
        let Some(&status) = message.first() else { return };
        let mut s = self.state();
        match status {
            0xF2 | 0xF8..=0xFD => s.clock.hear(port, message, at),
            0x90..=0xCF => {
                if s.queue.len() >= QUEUE {
                    s.queue.pop_front();
                }
                s.queue.push_back(Heard { port: port.into(), message: message.into(), at });
                let wake = s.wake.clone();
                drop(s);
                if let Some(wake) = wake {
                    wake();
                }
            }
            _ => {}
        }
    }

    /// Call `wake` whenever a message is queued: the window may be asleep.
    pub fn wake_with(&self, wake: impl Fn() + Send + Sync + 'static) {
        self.state().wake = Some(Arc::new(wake));
    }

    /// The messages since the last call, oldest first.
    pub fn take(&self) -> Vec<Heard> {
        self.state().queue.drain(..).collect()
    }

    pub fn beat(&self, now: Instant) -> Option<ClockBeat> {
        self.state().clock.beat(now)
    }

    /// The port the clock comes from.
    pub fn clock_port(&self) -> String {
        self.state().clock.port().into()
    }

    /// The ports open now.
    pub fn ports(&self) -> Vec<String> {
        self.state().ports.clone()
    }
}

/// How the name of a port made by this crate's own tests begins. A virtual port is seen by every
/// program on the machine, so a test run beside the open app would hand it a clock and a pedal;
/// [`Controllers::start`] never opens a port named so.
const TEST_PORT: &str = "test-pedal-";

/// The ports to listen on among `names`: all but the one the synth's own keys and knobs come in on,
/// which the engine reads ([`ports::pick_port`] with the same `wanted`), and all but a test's own
/// ([`TEST_PORT`]) unless `test_ports` asks for them.
fn others(names: &[String], wanted: Option<&str>, test_ports: bool) -> Vec<String> {
    let own = ports::pick_port(names, wanted, ports::Direction::In);
    let mut out: Vec<String> =
        names.iter().enumerate().filter(|(i, n)| Some(*i) != own && (test_ports || !n.starts_with(TEST_PORT))).map(|(_, n)| n.clone()).collect();
    out.sort();
    out.dedup();
    out
}

/// The thread that keeps the controllers' ports open, for as long as this is held.
pub struct Controllers {
    _alive: Sender<()>,
}

impl Controllers {
    /// Listen into `inbox`. `wanted` gives the port the person chose for the synth, now and after
    /// each change. A port a test of this crate made is left closed.
    pub fn start(inbox: Arc<Inbox>, wanted: impl Fn() -> Option<String> + Send + 'static) -> Option<Self> {
        Self::start_hearing(inbox, wanted, ports::list_input_ports, false)
    }

    /// [`Self::start`] over the ports `list` names, and with `test_ports` a test's own port is opened too.
    /// No port that `list` leaves out is opened.
    fn start_hearing(
        inbox: Arc<Inbox>,
        wanted: impl Fn() -> Option<String> + Send + 'static,
        list: impl Fn() -> Vec<String> + Send + 'static,
        test_ports: bool,
    ) -> Option<Self> {
        let (alive, gone) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("ps3300-controllers".into()).spawn(move || {
            let mut open: HashMap<String, Option<MidiInputConnection<()>>> = HashMap::new();
            // The test ports left closed at the last look, so each is logged once and not every second.
            let mut left_closed: Vec<String> = Vec::new();
            loop {
                let seen = list();
                let names = others(&seen, wanted().as_deref(), test_ports);
                let closed: Vec<String> = if test_ports { Vec::new() } else { seen.iter().filter(|n| n.starts_with(TEST_PORT)).cloned().collect() };
                for n in closed.iter().filter(|n| !left_closed.contains(n)) {
                    tracing::info!("controller port left closed, a test made it: {n}");
                }
                left_closed = closed;
                open.retain(|n, _| {
                    let stays = names.contains(n);
                    if !stays {
                        tracing::info!("controller port closed: {n}");
                    }
                    stays
                });
                for n in &names {
                    // One that would not open is tried again when it is plugged in again.
                    open.entry(n.clone()).or_insert_with(|| listen(n, inbox.clone()));
                }
                let mut heard: Vec<String> = open.iter().filter(|(_, c)| c.is_some()).map(|(n, _)| n.clone()).collect();
                heard.sort();
                inbox.state().ports = heard;
                if gone.recv_timeout(LOOK_EVERY) == Err(RecvTimeoutError::Disconnected) {
                    inbox.state().ports.clear();
                    return;
                }
            }
        });
        match spawned {
            Ok(_) => Some(Self { _alive: alive }),
            Err(e) => {
                tracing::warn!("no MIDI controller is heard: no thread to listen on ({e})");
                None
            }
        }
    }
}

fn listen(name: &str, inbox: Arc<Inbox>) -> Option<MidiInputConnection<()>> {
    ports::watch_ports();
    let opened = (|| {
        let mut input = MidiInput::new("ps3300-controllers").map_err(|e| e.to_string())?;
        input.ignore(Ignore::SysexAndActiveSense);
        let port = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| n == name)).ok_or("it is gone")?;
        let from = name.to_string();
        input.connect(&port, "ps3300-controller-in", move |_, m, ()| inbox.hear(&from, m, Instant::now()), ()).map_err(|e| e.to_string())
    })();
    match opened {
        Ok(c) => {
            tracing::info!("controller port open: {name}");
            Some(c)
        }
        Err(e) => {
            tracing::warn!("controller port {name} not opened: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tick_len(bpm: f64) -> f64 {
        60.0 / bpm / TICKS_A_BEAT
    }

    /// `n` ticks at `bpm` from `t0` + `from` s, each late by what `late` gives in ms.
    fn ticks(c: &mut ClockFollower, t0: Instant, from: f64, bpm: f64, n: usize, late: impl Fn(usize) -> f64) -> f64 {
        for k in 0..n {
            c.hear("Drum machine", &[0xF8], t0 + Duration::from_secs_f64(from + k as f64 * tick_len(bpm) + late(k) / 1000.0));
        }
        from + n as f64 * tick_len(bpm)
    }

    #[test]
    fn a_clocks_tempo_and_beat_are_read_through_late_ticks() {
        let t0 = Instant::now();
        for bpm in [60.0, 97.5, 120.0, 174.0] {
            let mut c = ClockFollower::default();
            c.hear("Drum machine", &[0xFA], t0);
            // Up to 2 ms late, in no pattern.
            ticks(&mut c, t0, 0.0, bpm, 96, |k| [0.0, 1.4, 0.3, 2.0, 0.9][k * 7 % 5]);
            let now = t0 + Duration::from_secs_f64(95.5 * tick_len(bpm));
            let b = c.beat(now).unwrap();
            assert!((b.bpm - bpm).abs() < bpm * 0.01, "{} for {bpm}", b.bpm);
            assert!((b.at - 95.5 / 24.0).abs() < 0.01, "beat {} for {}", b.at, 95.5 / 24.0);
        }
    }

    #[test]
    fn a_start_is_the_first_beat_and_a_song_position_is_its_own() {
        let (t0, mut c) = (Instant::now(), ClockFollower::default());
        let end = ticks(&mut c, t0, 0.0, 120.0, 31, |_| 0.0);
        c.hear("Drum machine", &[0xFA], t0 + Duration::from_secs_f64(end));
        let end = ticks(&mut c, t0, end, 120.0, 1, |_| 0.0);
        let at = |c: &ClockFollower, s: f64| c.beat(t0 + Duration::from_secs_f64(s)).unwrap().at;
        assert!((at(&c, end - tick_len(120.0))).abs() < 1e-6, "the tick after a start is beat 0");
        // Sixteenth 36 is beat 9.
        c.hear("Drum machine", &[0xF2, 36, 0], t0 + Duration::from_secs_f64(end));
        ticks(&mut c, t0, end, 120.0, 1, |_| 0.0);
        assert!((at(&c, end) - 9.0).abs() < 1e-6, "{}", at(&c, end));
    }

    #[test]
    fn a_new_tempo_is_taken_up_within_half_a_beat_and_silence_ends_it() {
        let (t0, mut c) = (Instant::now(), ClockFollower::default());
        let end = ticks(&mut c, t0, 0.0, 90.0, 60, |_| 0.0);
        let end = ticks(&mut c, t0, end, 140.0, 12, |_| 0.0);
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let bpm = c.beat(at(end)).unwrap().bpm;
        assert!((bpm - 140.0).abs() < 1.0, "{bpm}");
        assert_eq!(c.beat(at(end + 0.6)), None);
        // Two clocks at once are not one twice as fast.
        let mut two = ClockFollower::default();
        for k in 0..48 {
            let t = at(f64::from(k) * tick_len(120.0));
            two.hear("A", &[0xF8], t);
            two.hear("B", &[0xF8], t + Duration::from_millis(7));
        }
        let b = two.beat(at(47.0 * tick_len(120.0))).unwrap().bpm;
        assert!((b - 120.0).abs() < 0.5 && two.port() == "A", "{b} from {}", two.port());
    }

    #[test]
    fn the_inbox_keeps_presses_and_wakes_the_window() {
        let inbox = Inbox::default();
        let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let w = woken.clone();
        inbox.wake_with(move || {
            w.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let now = Instant::now();
        for m in [&[0xB0u8, 64, 127][..], &[0x80, 60, 0], &[0xF8], &[0xFE], &[0xC3, 5], &[0xF0, 1, 0xF7], &[0xE0, 0, 64]] {
            inbox.hear("Pedal", m, now);
        }
        let got: Vec<Vec<u8>> = inbox.take().into_iter().map(|h| (h.at == now).then_some(h.message).expect("stamped as it came in")).collect();
        assert_eq!(got, [vec![0xB0, 64, 127], vec![0xC3, 5]]);
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(inbox.take().is_empty());
    }

    /// The ports as listed with the synth plugged in: its own keys and knobs are left to the engine,
    /// its 5-pin input is a controller's.
    #[test]
    fn the_synths_own_port_is_left_alone() {
        let ins: Vec<String> = ["microAUDIO CTRL", "microAUDIO MIDI IN", "PS-3300 MIDI IN", "PS-3300 KBD/KNOB"].map(String::from).into();
        assert_eq!(others(&ins, None, false), ["PS-3300 MIDI IN", "microAUDIO CTRL", "microAUDIO MIDI IN"]);
        assert_eq!(others(&ins[..2], None, false), ["microAUDIO CTRL", "microAUDIO MIDI IN"]);
    }

    /// The port the test below makes is listed to every program on the machine. The app's listener
    /// leaves it out, with the synth plugged in and without; only a listener that asks hears it.
    #[test]
    fn a_tests_own_port_is_left_closed() {
        let made = format!("{TEST_PORT}4242");
        let ins: Vec<String> = ["microAUDIO CTRL", made.as_str(), "PS-3300 KBD/KNOB"].map(String::from).into();
        assert_eq!(others(&ins, None, false), ["microAUDIO CTRL"]);
        assert_eq!(others(&ins[..2], None, false), ["microAUDIO CTRL"]);
        assert_eq!(others(&ins, None, true), ["microAUDIO CTRL", made.as_str()]);
        // A pedal board whose name only holds the words is a pedal board.
        let board: Vec<String> = ["My test-pedal-board"].map(String::from).into();
        assert_eq!(others(&board, None, false), ["My test-pedal-board"]);
    }

    /// A real port, opened by another process, plugged in and played after the listening began:
    /// its ticks set the tempo, its pedal arrives, and once it is gone so is its port. A listener
    /// started by the app's rule never opens that port and hears none of it.
    ///
    /// Neither listener is told of a port the test did not make, so no controller plugged into this
    /// machine is opened. A second port of the pedal's stands for those: a listener that is not told of
    /// it leaves it closed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_controller_plugged_in_later_is_heard() {
        use std::process::{Child, Command};
        /// The pedal's process ends with the test, also with one that fails.
        struct Pedal(Child);
        impl Pedal {
            fn unplug(&mut self) {
                self.0.kill().ok();
                self.0.wait().ok();
            }
        }
        impl Drop for Pedal {
            fn drop(&mut self) {
                self.unplug();
            }
        }
        let wait = |done: &dyn Fn() -> bool| (0..80).any(|_| done() || { std::thread::sleep(Duration::from_millis(100)); false });
        let only = |names: &[&String]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            move || ports::list_input_ports().into_iter().filter(|n| names.contains(n)).collect::<Vec<_>>()
        };
        // Not a name the synth's port is picked by: with no synth plugged in, one that says ps3300 is
        // taken for the synth's own and never listened to.
        let name = format!("{TEST_PORT}{}", std::process::id());
        assert!(!ports::port_matches(&name, None));
        let other = other_port(&name);
        let inbox = Arc::new(Inbox::default());
        let held = Controllers::start_hearing(inbox.clone(), || None, only(&[&name]), true);
        let apps = Arc::new(Inbox::default());
        let apps_held = Controllers::start_hearing(apps.clone(), || None, only(&[&name, &other]), false);
        std::thread::sleep(Duration::from_millis(300));
        let mut pedal = Pedal(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "controllers::tests::play_a_virtual_pedal", "--ignored", "--nocapture", "--test-threads=1"])
                .env(PEDAL_ENV, &name)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        let heard = wait(&|| inbox.take().iter().any(|h| h.port == name && h.message == [0xB0, 64, 127]));
        let mut bpm = 0.0;
        let timed = wait(&|| {
            std::thread::sleep(Duration::from_millis(500));
            inbox.clock_port() == name && inbox.beat(Instant::now()).is_some_and(|b| b.bpm > 100.0 && b.bpm < 140.0)
        });
        if let Some(b) = inbox.beat(Instant::now()) {
            bpm = b.bpm;
        }
        // Read while the pedal still plays, after the other listener has had it for seconds.
        let there = ports::list_input_ports().contains(&other);
        let (opened, apps_opened) = (inbox.ports(), apps.ports());
        let apps_heard = apps.take();
        let apps_clock = apps.clock_port();
        pedal.unplug();
        let left = wait(&|| !inbox.ports().contains(&name));
        assert!(heard, "its pedal never arrived");
        assert!(timed, "its clock was read as {bpm} bpm from {:?}", inbox.clock_port());
        assert!(there, "the pedal has no second port to leave closed");
        assert_eq!(opened, [name], "a test opened a port that is not its own");
        assert!(left, "its port stayed open");
        assert_eq!(apps_opened, Vec::<String>::new(), "a listener by the app's rule opened a test's port");
        assert!(apps_heard.is_empty() && apps_clock.is_empty(), "a listener by the app's rule heard a test's port: {apps_heard:?} (clock from {apps_clock:?})");
        drop(apps_held);
        drop(held);
        assert!(wait(&|| inbox.ports().is_empty()), "the thread outlived what held it");
    }

    const PEDAL_ENV: &str = "PS3300_TEST_PEDAL_PORT";

    /// The second port of the pedal whose first is `name`.
    fn other_port(name: &str) -> String {
        format!("{name}-other")
    }

    /// Run only as the child of the test above: a virtual pedal board sending a 120 bpm clock and
    /// a press twice a second until killed. Nothing is sent on its second port.
    #[test]
    #[ignore = "helper process for a_controller_plugged_in_later_is_heard"]
    fn play_a_virtual_pedal() {
        let Ok(name) = std::env::var(PEDAL_ENV) else { return };
        #[cfg(unix)]
        {
            use midir::os::unix::VirtualOutput;
            let made = |name: &str| midir::MidiOutput::new("ps3300-test-pedal").unwrap().create_virtual(name).unwrap();
            let _other = made(&other_port(&name));
            let mut port = made(&name);
            let start = Instant::now();
            for k in 0..960u32 {
                std::thread::sleep((start + Duration::from_secs_f64(f64::from(k) * tick_len(120.0))).saturating_duration_since(Instant::now()));
                port.send(&[0xF8]).unwrap();
                if k % 24 == 0 {
                    port.send(&[0xB0, 64, 127]).unwrap();
                }
            }
        }
    }
}
