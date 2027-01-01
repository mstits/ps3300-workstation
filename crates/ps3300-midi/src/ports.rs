//! USB-MIDI port discovery and connection through midir.

use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::time::Instant;

use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

/// Substrings that identify the PS-3300 FS in a port name.
pub const AUTO_MATCH: [&str; 2] = ["ps-3300", "ps3300"];

/// A raw incoming message with its arrival time.
pub type RawIncoming = (Instant, Vec<u8>);

/// Whether `name` matches the override (exact or substring, case-insensitive)
/// or, with no override, looks like a PS-3300.
pub fn port_matches(name: &str, wanted: Option<&str>) -> bool {
    let lower = name.to_ascii_lowercase();
    match wanted {
        Some(w) => {
            let w = w.to_ascii_lowercase();
            lower == w || lower.contains(&w)
        }
        None => AUTO_MATCH.iter().any(|m| lower.contains(m)),
    }
}

/// Which way a port carries MIDI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Out,
    In,
}

/// Preference among ports that match. Over USB the PS-3300 FS shows four
/// ports: "SOUND" (out) and "KBD/KNOB" (in) are the synth itself, while
/// "MIDI OUT" and "MIDI IN" are its 5-pin DIN jacks passed through. Lower is
/// better; the DIN pass-through ports come last.
fn rank(name: &str, dir: Direction) -> u8 {
    let lower = name.to_ascii_lowercase();
    match dir {
        Direction::Out if lower.contains("sound") => 0,
        Direction::In if lower.contains("kbd") || lower.contains("knob") => 0,
        Direction::Out if lower.contains("midi out") => 2,
        Direction::In if lower.contains("midi in") => 2,
        _ => 1,
    }
}

/// The best rank must identify one port. A missing input allows send-only use,
/// but an ambiguous pair must not establish a connection.
#[derive(Debug)]
struct Ambiguous;

fn unique_best(names: &[String], score: impl Fn(&str) -> Option<u8>) -> Result<Option<usize>, Ambiguous> {
    let mut best = u8::MAX;
    let mut found = Ok(None);
    for (i, name) in names.iter().enumerate() {
        let Some(value) = score(name) else { continue };
        if value < best {
            best = value;
            found = Ok(Some(i));
        } else if value == best {
            found = Err(Ambiguous);
        }
    }
    found
}

fn preference(name: &str, wanted: Option<&str>, dir: Direction) -> Option<u8> {
    if wanted.is_some_and(|w| name.eq_ignore_ascii_case(w)) {
        Some(0)
    } else {
        port_matches(name, wanted).then(|| rank(name, dir) + 1)
    }
}

/// A unique exact override wins, then a unique best-ranked substring or auto match.
pub fn pick_port(names: &[String], wanted: Option<&str>, dir: Direction) -> Option<usize> {
    unique_best(names, |name| preference(name, wanted, dir)).unwrap_or_else(|_| {
        tracing::warn!("ambiguous MIDI {dir:?} selection for {wanted:?} among {names:?}. Choose a unique port name");
        None
    })
}

/// Replace only the endpoint role, keeping the unit identifier on either side.
/// Once a role is known, a broad override cannot select a different instrument.
fn input_choice(names: &[String], wanted: Option<&str>, out_name: &str) -> Result<Option<usize>, Ambiguous> {
    let lower = out_name.to_ascii_lowercase();
    let synth = port_matches(out_name, None);
    // A user-named bidirectional bus may itself end in "Out".
    if !synth && let Some(i) = unique_best(names, |n| n.eq_ignore_ascii_case(out_name).then_some(0))? {
        return Ok(Some(i));
    }
    let mut words: Vec<_> = lower.split(' ').collect();
    if let Some(role) = words.iter_mut().rfind(|w| **w == "out" || (synth && **w == "sound")) {
        *role = if *role == "sound" { "kbd/knob" } else { "in" };
        let paired = words.join(" ");
        return unique_best(names, |name| name.eq_ignore_ascii_case(&paired).then_some(0));
    }
    unique_best(names, |name| {
        if name.eq_ignore_ascii_case(out_name) {
            Some(0)
        } else if wanted.is_some() || synth {
            preference(name, wanted, Direction::In).map(|p| p + 1)
        } else {
            None
        }
    })
}

/// The unique input paired with the selected output. SOUND goes with KBD/KNOB
/// and OUT with IN. Other endpoints can share a name or match the override.
pub fn pick_input(names: &[String], wanted: Option<&str>, out_name: &str) -> Option<usize> {
    input_choice(names, wanted, out_name).ok().flatten()
}

fn checked_input_for(names: &[String], wanted: Option<&str>, out_name: &str) -> Result<Option<usize>, Ambiguous> {
    let found = input_choice(names, wanted, out_name).inspect_err(|_| {
        tracing::warn!("ambiguous MIDI inputs for {out_name} among {names:?}. Refusing the connection");
    })?;
    if found.is_none() {
        tracing::warn!(
            "no MIDI input goes with the output {out_name}: the connection sends, but no key, knob move or reply from the \
             synth will arrive. Inputs listed: {names:?}. Pick Auto (PS-3300), or a port whose input is listed"
        );
    }
    Ok(found)
}

type Looks = mpsc::Sender<(Direction, mpsc::Sender<Vec<String>>)>;

/// The thread that lists the ports, the first in the process to use MIDI. CoreMIDI tells only that
/// thread of port changes, and the process's one list moves on when it takes them
/// ([`take_port_changes`]). With every caller looking for itself, a port opened after the first of
/// them ended never appeared. It lives as long as the process. `None` when it could not start.
fn looker() -> Option<&'static Looks> {
    static LOOKER: OnceLock<Option<Looks>> = OnceLock::new();
    LOOKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel::<(Direction, mpsc::Sender<Vec<String>>)>();
            let (ready, started) = mpsc::channel();
            let spawned = std::thread::Builder::new().name("ps3300-midi-ports".into()).spawn(move || {
                // Kept, so this thread's is the first client and the process is never without one.
                let _first = MidiInput::new("ps3300-ports").map_err(|e| tracing::warn!("MIDI did not start: {e}"));
                let _ = ready.send(());
                for (way, answer) in rx {
                    take_port_changes();
                    let _ = answer.send(names(way));
                }
            });
            match spawned {
                Ok(_) => started.recv().ok().map(|()| tx),
                Err(e) => {
                    tracing::warn!("no thread to watch the MIDI ports, so one plugged in later may not be seen: {e}");
                    None
                }
            }
        })
        .as_ref()
}

/// Make sure the thread told of port changes is the one that stays: called before any MIDI client
/// is made.
pub(crate) fn watch_ports() {
    let _ = looker();
}

/// The ports as the thread that is told of changes sees them, or as this one does without it.
fn list(way: Direction) -> Vec<String> {
    let (answer, named) = mpsc::channel();
    match looker() {
        Some(ask) if ask.send((way, answer)).is_ok() => named.recv().unwrap_or_else(|_| {
            tracing::warn!("the thread that watches the MIDI ports has stopped");
            Vec::new()
        }),
        _ => {
            take_port_changes();
            names(way)
        }
    }
}

/// Lets CoreMIDI deliver the port changes it has queued for the calling thread. A thread that
/// reads the port list without running its run loop keeps the list it first saw: on 2026-12-10 a
/// virtual port opened by another process never appeared in 12 s of scans from such a thread, and
/// appeared within 1 s, then left within 1 s of closing, with this pass before each scan. One
/// pass with a zero timeout returns at once.
#[cfg(target_os = "macos")]
fn take_port_changes() {
    use core_foundation::base::TCFType;
    use core_foundation::runloop::CFRunLoop;
    use core_foundation::string::CFString;
    // Run loop modes are matched by name; this is the default mode's.
    let mode = CFString::from_static_string("kCFRunLoopDefaultMode");
    CFRunLoop::run_in_mode(mode.as_concrete_TypeRef(), std::time::Duration::ZERO, true);
}

#[cfg(not(target_os = "macos"))]
fn take_port_changes() {}

fn names(way: Direction) -> Vec<String> {
    let found = match way {
        Direction::In => MidiInput::new("ps3300-scan-in").map(|inp| inp.ports().iter().filter_map(|p| inp.port_name(p).ok()).collect()),
        Direction::Out => MidiOutput::new("ps3300-scan").map(|out| out.ports().iter().filter_map(|p| out.port_name(p).ok()).collect()),
    };
    found.unwrap_or_else(|e| {
        tracing::debug!("the MIDI ports could not be listed: {e}");
        Vec::new()
    })
}

/// Names of every MIDI input port the OS reports.
pub fn list_input_ports() -> Vec<String> {
    list(Direction::In)
}

/// Names of every MIDI output port the OS reports.
pub fn list_output_ports() -> Vec<String> {
    list(Direction::Out)
}

/// Live connection to the synth.
pub struct Connection {
    pub port_name: String,
    out: MidiOutputConnection,
    input: Option<MidiInputConnection<()>>,
}

impl Connection {
    pub(crate) fn has_input(&self) -> bool {
        self.input.is_some()
    }

    /// Reject ambiguous outputs or inputs before opening the output. With no
    /// matching input, warn and allow the existing send-only connection.
    pub fn open(wanted: Option<&str>, incoming: Sender<RawIncoming>) -> Option<Self> {
        watch_ports();
        let out = MidiOutput::new("ps3300-out").ok()?;
        let mut ports: Vec<_> = out.ports().into_iter().filter_map(|p| out.port_name(&p).ok().map(|n| (p, n))).collect();
        let names: Vec<String> = ports.iter().map(|(_, n)| n.clone()).collect();
        let (port, port_name) = ports.swap_remove(pick_port(&names, wanted, Direction::Out)?);
        let input = Self::open_input(wanted, &port_name, incoming).ok()?;
        let out = match out.connect(&port, "ps3300-workstation") {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!("could not open MIDI output {port_name}: {e}");
                return None;
            }
        };
        tracing::info!(port = %port_name, input = input.is_some(), "PS-3300 connected");
        Some(Self { port_name, out, input })
    }

    fn open_input(wanted: Option<&str>, out_name: &str, tx: Sender<RawIncoming>) -> Result<Option<MidiInputConnection<()>>, Ambiguous> {
        let mut input = match MidiInput::new("ps3300-in") {
            Ok(input) => input,
            Err(e) => {
                tracing::warn!("MIDI input did not start, so no key, knob move or reply from the synth will arrive: {e}");
                return Ok(None);
            }
        };
        input.ignore(Ignore::TimeAndActiveSense);
        let mut ports: Vec<_> = input.ports().into_iter().filter_map(|p| input.port_name(&p).ok().map(|n| (p, n))).collect();
        let names: Vec<String> = ports.iter().map(|(_, n)| n.clone()).collect();
        let Some(idx) = checked_input_for(&names, wanted, out_name)? else { return Ok(None) };
        let (port, in_name) = ports.swap_remove(idx);
        tracing::info!(port = %in_name, "PS-3300 input");
        let connected = input
            .connect(
                &port,
                "ps3300-workstation-in",
                move |_, bytes, _| {
                    let _ = tx.send((Instant::now(), bytes.to_vec()));
                },
                (),
            )
            .map_err(|e| tracing::warn!("could not open MIDI input {in_name}, so no key, knob move or reply from the synth will arrive: {e}"))
            .ok();
        Ok(connected)
    }

    pub fn send(&mut self, bytes: &[u8]) -> bool {
        match self.out.send(bytes) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("MIDI send failed: {e}");
                false
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn input_for(names: &[String], wanted: Option<&str>, out_name: &str) -> Option<usize> {
    checked_input_for(names, wanted, out_name).ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        assert!(port_matches("KORG PS-3300 FS MIDI 1", None));
        assert!(port_matches("ps3300", None));
        assert!(!port_matches("IAC Driver Bus 1", None));
        assert!(port_matches("IAC Driver Bus 1", Some("iac driver")));
        assert!(!port_matches("KORG PS-3300", Some("IAC")));
    }

    /// The four ports a PS-3300 FS shows on macOS over USB, as listed on
    /// 2026-12-08, in the order CoreMIDI reported them.
    #[test]
    fn picks_the_synth_not_the_din_pass_through() {
        let outs: Vec<String> = ["microAUDIO CTRL", "microAUDIO MIDI OUT", "PS-3300 MIDI OUT", "PS-3300 SOUND"].map(String::from).into();
        let ins: Vec<String> = ["microAUDIO CTRL", "microAUDIO MIDI IN", "PS-3300 MIDI IN", "PS-3300 KBD/KNOB"].map(String::from).into();
        assert_eq!(pick_port(&outs, None, Direction::Out), Some(3));
        assert_eq!(pick_port(&ins, None, Direction::In), Some(3));
        // An explicit override still wins.
        assert_eq!(pick_port(&outs, Some("ps-3300 midi out"), Direction::Out), Some(2));
        assert_eq!(pick_port(&outs, Some("microAUDIO MIDI"), Direction::Out), Some(1));
        assert_eq!(pick_port(&["IAC Bus".to_string()], None, Direction::Out), None);
    }

    /// The input that goes with each output a person can choose, on the ports the unit shows (as
    /// in the test above). The window's port picker passes the output's whole name. Seen failing
    /// with `pick_input` trying only the output's own name and the override, as `open_input` did:
    /// "PS-3300 SOUND" by name found no input (`None` for `Some("PS-3300 KBD/KNOB")`).
    #[test]
    fn an_output_chosen_by_name_finds_the_input_that_goes_with_it() {
        let ins: Vec<String> = ["microAUDIO CTRL", "microAUDIO MIDI IN", "PS-3300 MIDI IN", "PS-3300 KBD/KNOB"].map(String::from).into();
        let input = |wanted: Option<&str>, out: &str| pick_input(&ins, wanted, out).map(|i| ins[i].as_str());
        assert_eq!(input(None, "PS-3300 SOUND"), Some("PS-3300 KBD/KNOB"), "auto-detect, as before");
        assert_eq!(input(Some("ps-3300"), "PS-3300 SOUND"), Some("PS-3300 KBD/KNOB"), "part of a name, as before");
        assert_eq!(input(Some("microAUDIO CTRL"), "microAUDIO CTRL"), Some("microAUDIO CTRL"), "one name both ways, as before");
        assert_eq!(input(Some("PS-3300 SOUND"), "PS-3300 SOUND"), Some("PS-3300 KBD/KNOB"), "the synth's output by name");
        assert_eq!(input(Some("PS-3300 MIDI OUT"), "PS-3300 MIDI OUT"), Some("PS-3300 MIDI IN"), "the DIN jacks pair with each other");
        assert_eq!(input(Some("microAUDIO MIDI OUT"), "microAUDIO MIDI OUT"), Some("microAUDIO MIDI IN"), "another interface's DIN pair");
        let no_synth = ["IAC Bus".to_string()];
        assert_eq!(pick_input(&no_synth, Some("PS-3300 SOUND"), "PS-3300 SOUND"), None, "no input of the synth's is listed");
        assert_eq!(pick_input(&ins, Some("Other OUT"), "Other OUT"), None, "an output with no input to pair");
    }

    #[test]
    fn bidirectional_bus_can_have_out_in_its_name() {
        let names = ["IAC Driver Mix In", "IAC Driver Mix Out"].map(String::from);
        assert_eq!(pick_input(&names, Some("IAC Driver Mix Out"), &names[1]), Some(1));
    }

    #[test]
    fn port_choice_prefers_a_unique_exact_override_before_ranking() {
        let outs = ["Rack SOUND", "Rack"].map(String::from);
        assert_eq!(pick_port(&outs, Some("rack"), Direction::Out), Some(1));
        let duplicate = ["Rack SOUND", "Rack", "RACK"].map(String::from);
        assert_eq!(pick_port(&duplicate, Some("rack"), Direction::Out), None);
    }

    #[test]
    fn port_choice_has_no_list_order_tiebreaker() {
        let mut outs = ["PS-3300 A SOUND", "PS-3300 B SOUND", "PS-3300 A MIDI OUT"].map(String::from);
        for _ in 0..2 {
            assert_eq!(pick_port(&outs, None, Direction::Out), None);
            assert_eq!(pick_port(&outs, Some("ps-3300"), Direction::Out), None);
            assert_eq!(pick_port(&outs, Some("ps-3300 b"), Direction::Out), Some(1));
            outs.reverse();
        }
        let outs = ["PS-3300 A MIDI OUT", "PS-3300 B MIDI OUT", "PS-3300 B SOUND"].map(String::from);
        assert_eq!(pick_port(&outs, None, Direction::Out), Some(2));
    }

    #[test]
    fn port_choice_pairs_sound_with_the_same_instrument() {
        let mut ins = ["PS-3300 A KBD/KNOB", "PS-3300 B MIDI IN", "PS-3300 B KBD/KNOB"].map(String::from);
        for _ in 0..2 {
            for wanted in [None, Some("PS-3300"), Some("PS-3300 B SOUND")] {
                let chosen = pick_input(&ins, wanted, "ps-3300 b sound").map(|i| ins[i].as_str());
                assert_eq!(chosen, Some("PS-3300 B KBD/KNOB"));
            }
            ins.reverse();
        }
    }

    #[test]
    fn port_choice_never_borrows_a_different_unit_or_the_din_input() {
        let ins = ["PS-3300 A KBD/KNOB", "PS-3300 B MIDI IN"].map(String::from);
        for names in [&ins[..], &ins[..1], &ins[1..]] {
            for wanted in [None, Some("PS-3300 B"), Some("PS-3300 B SOUND")] {
                assert_eq!(pick_input(names, wanted, "PS-3300 B SOUND"), None);
            }
        }
    }

    #[test]
    fn port_choice_uses_the_matching_din_input_before_a_broad_override() {
        let ins = ["PS-3300 A MIDI IN", "PS-3300 B KBD/KNOB", "PS-3300 B MIDI IN"].map(String::from);
        assert_eq!(pick_input(&ins, Some("PS-3300"), "PS-3300 B MIDI OUT"), Some(2));
        assert_eq!(pick_input(&ins[..2], None, "PS-3300 B MIDI OUT"), None);
        let other = ["Rack A MIDI IN", "Rack B MIDI IN"].map(String::from);
        assert_eq!(pick_input(&other, Some("Rack"), "Rack B MIDI OUT"), Some(1));
    }

    #[test]
    fn port_choice_rejects_duplicate_inputs_even_with_a_fallback() {
        for (out, pair) in [("Rack", "Rack"), ("Rack MIDI OUT", "Rack MIDI IN"), ("PS3300 SOUND", "PS3300 KBD/KNOB")] {
            let ins = [pair.to_string(), pair.to_ascii_lowercase(), "PS3300 MIDI IN".to_string()];
            assert_eq!(pick_input(&ins, Some(out), out), None, "{out}");
        }
    }

    const HOTPLUG_ENV: &str = "PS3300_TEST_HOTPLUG_PORT";

    /// A synth switched on or off is another process's port appearing or leaving; a port this
    /// process opens itself shows at once either way, so the test opens it from a child.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_port_another_process_opens_and_closes_reaches_the_list() {
        another_process_s_port_comes_and_goes();
    }

    /// CoreMIDI tells the thread that used it first about port changes, and that thread may be
    /// gone. Run in a process of its own, where no other test has used MIDI before. Seen failing
    /// with each caller listing the ports on its own thread.
    #[cfg(target_os = "macos")]
    #[test]
    fn port_changes_arrive_after_the_first_thread_to_look_is_gone() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ports::tests::look_after_the_first_thread_is_gone", "--ignored", "--test-threads=1"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    }

    /// Run only as the child of the test above.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "helper process for port_changes_arrive_after_the_first_thread_to_look_is_gone"]
    fn look_after_the_first_thread_is_gone() {
        std::thread::spawn(list_input_ports).join().unwrap();
        another_process_s_port_comes_and_goes();
    }

    #[cfg(target_os = "macos")]
    fn another_process_s_port_comes_and_goes() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::time::Duration;
        let poll = |want: &dyn Fn() -> bool| (0..50).any(|_| want() || { std::thread::sleep(Duration::from_millis(100)); false });
        // A workstation running beside the tests must not take it for the synth.
        let name = format!("test-hotplug-{}", std::process::id());
        assert!(!port_matches(&name, None));
        assert!(!list_output_ports().contains(&name), "the port is not there before the child opens it");
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "ports::tests::hold_a_virtual_port", "--ignored", "--nocapture", "--test-threads=1"])
            .env(HOTPLUG_ENV, &name)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = lines.any(|l| l.is_ok_and(|l| l.contains("HOTPLUG READY")));
        let appeared = ready && poll(&|| list_output_ports().contains(&name));
        child.kill().ok();
        child.wait().ok();
        let left = poll(&|| !list_output_ports().contains(&name));
        assert!(ready, "the child opened no port");
        assert!(appeared, "a port opened after the first scan never reached the list");
        assert!(left, "a port closed after it was listed never left the list");
    }

    /// Run only as the child of the test above: holds a virtual port until killed.
    #[test]
    #[ignore = "helper process for a_port_another_process_opens_and_closes_reaches_the_list"]
    #[allow(clippy::print_stdout)]
    fn hold_a_virtual_port() {
        let Ok(name) = std::env::var(HOTPLUG_ENV) else { return };
        #[cfg(unix)]
        {
            use midir::os::unix::VirtualInput;
            let input = MidiInput::new("ps3300-test-hotplug").unwrap();
            let _port = input.create_virtual(&name, |_, _, ()| {}, ()).unwrap();
            println!("HOTPLUG READY");
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
    }
}
