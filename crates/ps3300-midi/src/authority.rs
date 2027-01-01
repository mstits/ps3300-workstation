//! One process drives the synth: an OS file lock an engine takes before it opens MIDI.
//!
//! The window, `--headless`, the stdio bridge's own engine and a spike each start an engine, and
//! CoreMIDI lets any number of processes send to one port. Without a lock, a second process's
//! connect probe could nudge pots in the middle of another process's take. [`crate::Engine::start`]
//! takes the lock on [`crate::EngineConfig::midi_lock`] ([`default_path`] in the app) when MIDI is
//! enabled, before its worker exists, and keeps it in a [`Claim`]. An engine that finds the lock
//! held, or cannot open or lock the file, stays offline and reports why ([`Refused`],
//! [`crate::Engine::midi_refusal`]); a file it cannot lock does not show that no other process
//! drives the synth.
//!
//! A refused engine keeps trying. Before each port scan its worker asks the claim
//! ([`Claim::hold`]), which tries the lock again at most every [`RETRY_EVERY`], and the worker
//! opens MIDI once the claim has it. A window started while a stdio bridge's headless engine drove
//! the synth comes up offline, and takes the synth when the bridge hands it over
//! (`StdioBridge::stop_local` shuts that engine down), within [`RETRY_EVERY`] and one port scan.
//!
//! The lock is `flock` with `LOCK_EX | LOCK_NB`, through [`std::fs::File::try_lock`] (stable since
//! Rust 1.89). A `flock` lock belongs to one open of the file: a refused try closes its own open and
//! leaves the holder's lock alone, and two engines in one process lock through two opens, so the
//! second is refused as a second process would be. The OS drops the lock when the file closes, so
//! it ends with the process however the process ends.
//!
//! # How the claim ends
//!
//! The engine's worker thread holds the claim's end ([`EndOnDrop`]) and drops it as that thread
//! ends: after the worker's drop guard has released the synth and closed the port (`crate::engine`
//! lists those events). Ending lets go of the lock and stops the retries. Per event on that list,
//! and the others a piece of lasting work must answer for:
//!
//! - `Engine::shutdown` (the window closing, `--headless` stopping, the stdio bridge handing the
//!   synth to the GUI): ends it once the worker ends. It ends at the shutdown, not when the last
//!   `Arc<Engine>` goes, since a server or a job may keep a handle after the shutdown. The
//!   shutdown returns once the worker's release is out; the lock goes a moment later, as the
//!   thread returns.
//! - The last `Arc<Engine>` dropped: ends it when the worker finds the engine gone.
//! - A panic in a tick: the worker is dead and drives nothing; ends it as the thread unwinds out of
//!   its guard. Tested in `engine::tests::a_panic_in_a_tick_ends_the_midi_lock_claim`, where the
//!   fault command that makes a tick panic is reachable.
//! - A signal: `Engine::stop_all` shuts every engine down; the exit that follows ends it anyway.
//! - The process killed (SIGKILL, a crash): the OS closes the file and drops the lock.
//! - The worker thread failing to start: the closure that held the end is dropped, and ends it.
//! - The holder letting go while this engine is refused: survived, and the claim takes the lock.
//! - Another process taking the lock while this engine is refused: survived; the refusal names the
//!   new holder, and the engine wakes the window so its title follows.
//! - The port unplugged, replugged or changed: survived. The lock is the right to drive the synth,
//!   not the connection, and the worker keeps it while it runs offline.
//! - The window taking control (`lost_control`), a MIDI file starting (`PlaybackWatch`), an edit to
//!   a drone's field (`DroneClaims`): within one process, between holders of the same engine; they
//!   do not touch the lock.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The lock file's name under the app data directory.
pub const LOCK_FILE: &str = "midi.lock";

/// How often a refused engine tries the lock again: its worker asks before each port scan, which
/// is every tick while it has no lock, and the claim tries at most this often. It bounds how long
/// the synth goes undriven after its holder lets go, besides the port scan that follows.
pub const RETRY_EVERY: Duration = Duration::from_millis(250);

/// The file every process locks: `<app data dir>/midi.lock`, which is
/// `~/Library/Application Support/ps3300/midi.lock` on macOS. It is found through `HOME`, not
/// `TMPDIR`, since a client may start the stdio bridge with a `TMPDIR` of its own. With no home
/// directory in the environment it is `ps3300-midi.lock` in the temp directory, which keeps apart
/// only processes that see the same `TMPDIR`.
pub fn default_path() -> PathBuf {
    match ps3300_core::paths::app_data_dir() {
        Some(dir) => dir.join(LOCK_FILE),
        None => std::env::temp_dir().join("ps3300-midi.lock"),
    }
}

/// The right to drive the synth, held while this value lives. Dropping it, or the process ending
/// in any way, lets go of it.
#[derive(Debug)]
pub struct MidiLock {
    path: PathBuf,
    /// Closing the file drops the lock.
    _file: File,
}

/// Why [`MidiLock::take`] did not take the lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Another process (or another engine in this one) holds it. `holder` is what the holder
    /// wrote in the file, its pid and command line, when there was something to read.
    Held { path: PathBuf, holder: Option<String> },
    /// The file could not be created, opened or locked.
    Failed { path: PathBuf, error: String },
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Held { path, holder: Some(h) } => write!(f, "another process drives the synth: {h} holds the MIDI lock {}", path.display()),
            Refused::Held { path, holder: None } => write!(f, "another process holds the MIDI lock {} and has not said which", path.display()),
            Refused::Failed { path, error } => {
                write!(f, "the MIDI lock {} could not be taken ({error}), so nothing shows that no other process drives the synth", path.display())
            }
        }
    }
}

/// Open `path` and lock it without waiting, creating the file and its folder when missing. The
/// lock lasts while the returned file is open.
fn open_locked(path: &Path) -> Result<File, Refused> {
    let failed = |e: std::io::Error| Refused::Failed { path: path.to_path_buf(), error: e.to_string() };
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(failed)?;
    }
    // Not truncated on open: the holder's text stays until the lock is ours.
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path).map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(Refused::Held { path: path.to_path_buf(), holder: holder(path) }),
        Err(TryLockError::Error(e)) => Err(failed(e)),
    }
}

/// Whether the lock on `path` is free now, by taking it and letting go at once, with no record in
/// the file or the log. What it says can change before the caller acts on it: a process may take
/// the lock in between, and then the caller's own take is refused.
pub fn check(path: &Path) -> Result<(), Refused> {
    open_locked(path).map(drop)
}

impl MidiLock {
    /// Take the lock on `path` without waiting, creating the file and its folder when missing.
    /// Once it is held, the file says who holds it (this process's pid and command line), for
    /// the refusal another process reports.
    pub fn take(path: &Path) -> Result<MidiLock, Refused> {
        let file = open_locked(path)?;
        if let Err(e) = file.set_len(0).and_then(|()| (&file).write_all(describe_self().as_bytes())) {
            tracing::debug!("the MIDI lock {} is held, but saying who holds it failed: {e}", path.display());
        }
        tracing::info!("this process holds the MIDI lock {}; no other ps3300 process opens MIDI until it lets go", path.display());
        Ok(MidiLock { path: path.to_path_buf(), _file: file })
    }

    /// The file this lock is on.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MidiLock {
    fn drop(&mut self) {
        tracing::info!("letting go of the MIDI lock {}", self.path.display());
    }
}

/// One engine's claim on the synth: the lock while it holds it, else why not. The engine reports
/// it ([`crate::Engine::midi_refusal`]); its worker asks it before each port scan, which tries again
/// while it is refused ([`Claim::hold`]), and ends it as the worker's thread ends ([`EndOnDrop`]).
#[derive(Debug)]
pub struct Claim {
    path: PathBuf,
    state: Mutex<ClaimState>,
}

#[derive(Debug)]
enum ClaimState {
    /// Held; the lock is kept for its drop, which lets go.
    Held { _lock: MidiLock },
    /// Refused at the last try, `tried`.
    Refused { why: Refused, tried: Instant },
    /// The engine's worker has ended: the lock is let go and never tried again.
    Ended,
}

/// What [`Claim::hold`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Held since before this call.
    Held,
    /// Taken by this call, after a refusal: the holder let go.
    Taken,
    /// Not held: still refused, or ended. `changed` when this call's try found a refusal that reads
    /// differently from the last one, such as another holder.
    Refused { changed: bool },
}

impl Claim {
    /// Try the lock on `path` once, at `now`. A refusal is kept, for [`Claim::refusal`] and for the
    /// next try.
    pub fn take(path: &Path, now: Instant) -> Claim {
        let state = match MidiLock::take(path) {
            Ok(lock) => ClaimState::Held { _lock: lock },
            Err(why) => ClaimState::Refused { why, tried: now },
        };
        Claim { path: path.to_path_buf(), state: Mutex::new(state) }
    }

    fn state(&self) -> MutexGuard<'_, ClaimState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Why the lock is not held, while it is refused; `None` once held, and after the end.
    pub fn refusal(&self) -> Option<Refused> {
        match &*self.state() {
            ClaimState::Refused { why, .. } => Some(why.clone()),
            ClaimState::Held { .. } | ClaimState::Ended => None,
        }
    }

    /// Whether the lock is held now. Tries nothing.
    pub fn is_held(&self) -> bool {
        matches!(*self.state(), ClaimState::Held { .. })
    }

    /// Whether the lock is held at `now`. While refused, tries again once [`RETRY_EVERY`] has passed
    /// since the last try, and keeps what the try found: the lock, or the refusal as it reads now.
    ///
    /// The engine's worker thread owns the claim's changes: it is the only caller of `hold`, before
    /// each port scan, and of [`Claim::end`], as it ends ([`EndOnDrop`]; the thread that starts the
    /// engine ends it instead only when the worker never started). Readers such as the window's
    /// title only read. So the try runs with the state unlocked, as it is file I/O and the window
    /// reads the refusal every pass, and nothing can change the state before the result is kept.
    pub fn hold(&self, now: Instant) -> Hold {
        let last = match &*self.state() {
            ClaimState::Held { .. } => return Hold::Held,
            ClaimState::Ended => return Hold::Refused { changed: false },
            ClaimState::Refused { tried, .. } if now.saturating_duration_since(*tried) < RETRY_EVERY => return Hold::Refused { changed: false },
            ClaimState::Refused { why, .. } => why.clone(),
        };
        match MidiLock::take(&self.path) {
            Ok(lock) => {
                tracing::info!("the MIDI lock {} is free again and this engine took it, so it now drives the synth (it was refused: {last})", self.path.display());
                *self.state() = ClaimState::Held { _lock: lock };
                Hold::Taken
            }
            Err(again) => {
                let changed = again != last;
                if changed {
                    tracing::info!("MIDI still not opened: {again}");
                }
                *self.state() = ClaimState::Refused { why: again, tried: now };
                Hold::Refused { changed }
            }
        }
    }

    /// Let go of the lock, if held, and stop trying: the engine's worker has ended. Only the
    /// worker's thread calls it (see [`Claim::hold`]).
    pub fn end(&self) {
        let was = std::mem::replace(&mut *self.state(), ClaimState::Ended);
        drop(was);
    }
}

/// Ends a [`Claim`] when dropped. The engine's worker thread holds one for its life, so the lock
/// goes as that thread ends, on a return and an unwind alike, and when the thread never starts.
#[derive(Debug)]
pub struct EndOnDrop(pub Arc<Claim>);

impl Drop for EndOnDrop {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// What the process holding the lock on `path` wrote about itself, if anything. Read without the
/// lock: in the moment after a new holder takes it and before it writes, this is the previous
/// holder's text or nothing, so a refusal can name a process that has just ended.
pub fn holder(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

/// `pid 4242 (ps3300 --mcp-stdio)`: this process, as a refusal names it.
fn describe_self() -> String {
    let mut args = std::env::args_os().map(|a| a.to_string_lossy().into_owned());
    let exe = args.next().map(|a| Path::new(&a).file_name().map_or_else(|| a.clone(), |n| n.to_string_lossy().into_owned())).unwrap_or_default();
    let line: Vec<String> = std::iter::once(exe).chain(args).collect();
    format!("pid {} ({})", std::process::id(), line.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineConfig};
    use std::io::Read as _;
    use std::process::{Child, Command, Stdio};

    /// Set only in a child this test binary starts: the path whose lock the child takes and holds
    /// until its stdin closes ([`held_for_parent`]).
    const HOLD_ENV: &str = "PS3300_TEST_HOLD_MIDI_LOCK";
    /// Set only in a child this test binary starts: the lock path its engines use
    /// ([`engines_take_wait_for_and_let_go_of_the_lock`]).
    const ENGINES_ENV: &str = "PS3300_TEST_ENGINE_MIDI_LOCK";
    /// A port name no real port contains, so an engine with MIDI on opens none.
    const NO_PORT: &str = "ps3300-authority-test-no-such-port";
    /// The longest wait for a lock let go to be free, or taken by an engine that waited for it.
    const RELEASE_WAIT: Duration = Duration::from_secs(10);

    /// A lock path of the calling test's own.
    fn temp_lock(tag: &str) -> PathBuf {
        ps3300_core::test_dir::fresh(&format!("authority-{tag}")).join(LOCK_FILE)
    }

    /// The text a holder with this pid writes first.
    fn written_by(pid: u32) -> String {
        format!("pid {pid} (")
    }

    /// An engine with MIDI on that can open no port, locking `path`.
    fn midi_on(path: &Path) -> EngineConfig {
        EngineConfig { midi_enabled: true, port_override: Some(NO_PORT.into()), midi_lock: path.to_path_buf(), ..Default::default() }
    }

    /// Try `take` until it succeeds or `wait` passes.
    fn take_within(path: &Path, wait: Duration) -> Result<MidiLock, Refused> {
        let deadline = Instant::now() + wait;
        loop {
            match MidiLock::take(path) {
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                other => return other,
            }
        }
    }

    /// Whether `done` holds within `wait`, asked every 10 ms.
    fn within(wait: Duration, done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + wait;
        loop {
            if done() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The child's part of a test that needs another process to hold the lock. In that child (a
    /// run of the same test with [`HOLD_ENV`] set, started by [`ChildTest::hold`]) it takes the lock
    /// on the path [`HOLD_ENV`] names, holds it until stdin closes, and says true; in the test's own
    /// process it says false. Each such test calls it first, so no helper test sits ignored.
    fn held_for_parent() -> bool {
        let Some(path) = std::env::var_os(HOLD_ENV) else { return false };
        let port = offer_port();
        let lock = MidiLock::take(Path::new(&path)).expect("the child takes the lock");
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        drop(lock);
        drop(port);
        true
    }

    /// Set only in a holder child, beside [`HOLD_ENV`]: the name of a virtual MIDI port the child
    /// offers while it holds the lock, a port an engine in the parent could open.
    const PORT_ENV: &str = "PS3300_TEST_HOLD_MIDI_PORT";

    /// The virtual port [`PORT_ENV`] names, when set, open while the returned connection lives.
    /// Dropping the connection disposes the port and the CoreMIDI client, so a child that offers
    /// one is let go ([`ChildTest::let_go`]), not killed. With the holder killed at the end of
    /// [`an_engine_opens_no_midi_while_another_process_holds_the_lock`], the client creation here
    /// failed (`InitError`) in 7 of 50 runs of that test alone, runs 7, 14, 21 and on to 49; let go,
    /// in none of 50. Trying again in the same child does not help: with a retry every 20 ms, the
    /// same 7 runs of 50 failed, each after 175 to 182 tries over 5 s, and no run was saved by one.
    #[cfg(unix)]
    fn offer_port() -> Option<midir::MidiInputConnection<()>> {
        use midir::os::unix::VirtualInput;
        let name = std::env::var(PORT_ENV).ok()?;
        let input = midir::MidiInput::new("ps3300-authority-test").expect("a MIDI client in the child");
        Some(input.create_virtual(&name, |_, _, ()| {}, ()).expect("the child offers a virtual port"))
    }

    #[cfg(not(unix))]
    fn offer_port() -> Option<()> {
        None
    }

    /// A child process running one test of this binary. Dropping it kills the process and waits
    /// for it, on a failed assertion as on a pass, so no child outlives its test.
    struct ChildTest(Child);

    impl ChildTest {
        /// Run `test` of this binary, by its full name, in a child with each of `vars` set; its
        /// output goes to `log`, or nowhere.
        fn start(test: &str, vars: &[(&str, &std::ffi::OsStr)], log: Option<&Path>) -> Self {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args([test, "--exact", "--nocapture", "--test-threads=1"]).envs(vars.iter().copied()).stdin(Stdio::piped());
            match log {
                Some(log) => {
                    let file = File::create(log).unwrap();
                    command.stdout(file.try_clone().unwrap()).stderr(file);
                }
                None => {
                    command.stdout(Stdio::null());
                }
            }
            ChildTest(command.spawn().unwrap())
        }

        /// A second process holding the lock on `path`, returned once the file names it as the
        /// holder. It runs `test`, the caller's own full name, which hands it to
        /// [`held_for_parent`].
        fn hold(test: &str, path: &Path) -> Self {
            Self::hold_with(test, &[(HOLD_ENV, path.as_os_str())], path)
        }

        /// [`ChildTest::hold`], with the child also offering a virtual MIDI port named `port`, open
        /// before it takes the lock.
        fn hold_offering(test: &str, path: &Path, port: &str) -> Self {
            Self::hold_with(test, &[(HOLD_ENV, path.as_os_str()), (PORT_ENV, port.as_ref())], path)
        }

        fn hold_with(test: &str, vars: &[(&str, &std::ffi::OsStr)], path: &Path) -> Self {
            let held = Self::start(test, vars, None);
            let mine = written_by(held.pid());
            assert!(within(Duration::from_secs(20), || holder(path).is_some_and(|h| h.starts_with(&mine))), "the child never took the lock on {}", path.display());
            held
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }

        /// Let go as a process that shuts down does: close the holder's stdin, so it drops the lock
        /// and exits. True once it has exited with success within `wait`.
        fn let_go(&mut self, wait: Duration) -> bool {
            drop(self.0.stdin.take());
            self.passed_within(wait)
        }

        /// Whether the child exits with success within `wait`; a child still running then is a
        /// failure (the drop kills it).
        fn passed_within(&mut self, wait: Duration) -> bool {
            let deadline = Instant::now() + wait;
            loop {
                match self.0.try_wait() {
                    Ok(Some(status)) => return status.success(),
                    Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                    _ => return false,
                }
            }
        }
    }

    impl Drop for ChildTest {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The lock holds between processes, not only threads. A second process takes it,
    /// and a take here is refused with that process named. Killing the second process, which then
    /// runs no code of its own, frees it: the OS let go.
    #[test]
    fn a_lock_another_process_holds_is_refused_until_that_process_dies() {
        if held_for_parent() {
            return;
        }
        let path = temp_lock("other-process");
        let child = ChildTest::hold("authority::tests::a_lock_another_process_holds_is_refused_until_that_process_dies", &path);
        let pid = child.pid();
        match MidiLock::take(&path) {
            Err(Refused::Held { holder: Some(h), .. }) => assert!(h.starts_with(&written_by(pid)), "the refusal names the child: {h}"),
            other => panic!("a lock another process holds must be refused, naming that process; got {other:?}"),
        }
        drop(child);
        let lock = take_within(&path, Duration::from_secs(2)).expect("a killed holder's lock is free");
        assert!(holder(&path).is_some_and(|h| h.starts_with(&written_by(std::process::id()))), "the new holder says so");
        drop(lock);
    }

    /// An engine asked to open MIDI while another process holds the lock opens none, though the
    /// port it names is there (the holder offers a virtual one): its worker runs the offline
    /// simulator and scans no port, and the engine says who holds the synth. Its retries over
    /// several [`RETRY_EVERY`] periods take nothing from a holder that still holds. The engine
    /// stops before the holder does, so with the lock working this process never lists a port (see
    /// [`engines_hold_the_lock_while_their_worker_runs`] for why that matters). The holder is let go
    /// at the end, not killed, so its CoreMIDI client is disposed ([`offer_port`] says why); a
    /// failed assertion still kills it through the drop.
    #[test]
    fn an_engine_opens_no_midi_while_another_process_holds_the_lock() {
        if held_for_parent() {
            return;
        }
        let path = temp_lock("engine-refused");
        // No PS-3300 in the name: an open app with no synth plugged in connects to any port that has
        // one, and on 2026-12-23 it took this test's three times.
        let port = format!("test-pedal-authority-{}", std::process::id());
        assert!(!crate::ports::port_matches(&port, None), "an open app would take {port} for the synth");
        let mut child = ChildTest::hold_offering("authority::tests::an_engine_opens_no_midi_while_another_process_holds_the_lock", &path, &port);
        let engine = Engine::start(EngineConfig { port_override: Some(port.clone()), ..midi_on(&path) });
        let at_start = (engine.status().midi_enabled, engine.midi_refusal());
        std::thread::sleep(RETRY_EVERY * 4);
        let after = engine.status();
        let after_refusal = engine.midi_refusal();
        engine.shutdown();
        let names_child = |r: &Option<Refused>| matches!(r, Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&written_by(child.pid())));
        assert!(!at_start.0 && !after.midi_enabled, "a refused engine must stay offline");
        assert_eq!(after.connection, crate::engine::ConnectionStatus::Disconnected, "a refused engine opens no port, though {port} is there");
        assert!(after.available_ports.is_empty(), "a refused engine's worker scans no port: {:?}", after.available_ports);
        assert!(names_child(&at_start.1), "the engine keeps who holds the synth: {:?}", at_start.1);
        assert!(names_child(&after_refusal), "retries while the holder holds take nothing: {after_refusal:?}");
        assert!(child.let_go(RELEASE_WAIT), "the holder let go and exited");
    }

    /// A refused claim tries again only once [`RETRY_EVERY`] has passed since its last try, and
    /// takes the lock once the holder has let go. It then holds it against a new take, the file
    /// names this process, and its end lets go.
    #[test]
    fn a_refused_claim_takes_the_lock_once_the_holder_lets_go() {
        if held_for_parent() {
            return;
        }
        let path = temp_lock("claim-takes");
        let mut child = ChildTest::hold("authority::tests::a_refused_claim_takes_the_lock_once_the_holder_lets_go", &path);
        let t0 = Instant::now();
        let claim = Claim::take(&path, t0);
        let refusal = claim.refusal();
        assert!(
            matches!(&refusal, Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&written_by(child.pid()))),
            "refused, naming the holder: {refusal:?}"
        );
        assert_eq!(claim.hold(t0 + RETRY_EVERY), Hold::Refused { changed: false }, "a lock still held stays refused");
        assert!(child.let_go(RELEASE_WAIT), "the holder let go and exited");
        assert_eq!(claim.hold(t0 + RETRY_EVERY + RETRY_EVERY / 2), Hold::Refused { changed: false }, "no try before RETRY_EVERY has passed");
        assert_eq!(claim.hold(t0 + RETRY_EVERY * 2), Hold::Taken, "a try after the holder let go takes the lock");
        assert!(claim.is_held() && claim.refusal().is_none());
        assert!(holder(&path).is_some_and(|h| h.starts_with(&written_by(std::process::id()))), "the file names this process");
        assert!(matches!(MidiLock::take(&path), Err(Refused::Held { .. })), "the claim holds it against a new take");
        assert_eq!(claim.hold(t0 + RETRY_EVERY * 3), Hold::Held);
        claim.end();
        assert!(!claim.is_held() && claim.refusal().is_none());
        assert_eq!(claim.hold(t0 + RETRY_EVERY * 4), Hold::Refused { changed: false }, "an ended claim tries nothing");
        assert!(MidiLock::take(&path).is_ok(), "the end lets go");
    }

    /// A refused claim follows a new holder: when the process holding the lock lets go and another
    /// takes it before this claim's next try, the try says the refusal changed and names the new
    /// one, so the window's title can follow.
    #[test]
    fn a_refused_claim_names_a_new_holder() {
        if held_for_parent() {
            return;
        }
        let path = temp_lock("claim-new-holder");
        let mut first = ChildTest::hold("authority::tests::a_refused_claim_names_a_new_holder", &path);
        let t0 = Instant::now();
        let claim = Claim::take(&path, t0);
        assert!(matches!(claim.refusal(), Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&written_by(first.pid()))));
        assert!(first.let_go(RELEASE_WAIT), "the first holder let go and exited");
        // Another open of the file: refused against it as against another process.
        let second = MidiLock::take(&path).expect("the new holder takes the lock");
        assert_eq!(claim.hold(t0 + RETRY_EVERY), Hold::Refused { changed: true }, "the refusal now reads differently");
        let refusal = claim.refusal();
        assert!(
            matches!(&refusal, Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&written_by(std::process::id()))),
            "the refusal names the new holder: {refusal:?}"
        );
        assert_eq!(claim.hold(t0 + RETRY_EVERY * 2), Hold::Refused { changed: false }, "the same holder again is no change");
        drop(second);
    }

    /// The engines' side, run in a child process: [`engines_take_wait_for_and_let_go_of_the_lock`].
    /// Once one of its engines holds the lock, its worker lists the ports, and CoreMIDI sends port
    /// changes to the thread that made a process's first client; a worker thread of this process
    /// that has since ended would keep `ports`' hot-plug test from seeing any (it failed 3 runs of 3
    /// beside such a test).
    #[test]
    fn engines_hold_the_lock_while_their_worker_runs() {
        if held_for_parent() {
            return;
        }
        if let Some(path) = std::env::var_os(ENGINES_ENV) {
            engines_take_wait_for_and_let_go_of_the_lock(Path::new(&path));
            return;
        }
        let path = temp_lock("engines");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let log = path.with_file_name("child.log");
        let mut child = ChildTest::start(ENGINES_TEST, &[(ENGINES_ENV, path.as_os_str())], Some(&log));
        let passed = child.passed_within(Duration::from_secs(90));
        drop(child);
        let said = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(passed, "the engines' lock checks failed in the child:\n{said}");
    }

    /// [`engines_hold_the_lock_while_their_worker_runs`] by its full name, for the child it starts
    /// and for the holder that child starts.
    const ENGINES_TEST: &str = "authority::tests::engines_hold_the_lock_while_their_worker_runs";

    /// The engines' checks on `path`, in a child process of their own:
    ///
    /// - An engine refused while another process holds the lock opens MIDI once that process lets
    ///   go, as the window does when the stdio bridge hands the synth over: its status turns MIDI
    ///   on and its refusal clears, and the file names this process.
    /// - Its shutdown lets go while its handle lives (a server can keep one after the bridge hands
    ///   the synth over).
    /// - A second engine in this process is refused while the first runs, as in another process.
    /// - Dropping the last handle lets go.
    ///
    /// The override names no port, so none opens, but a worker that holds the lock lists the ports:
    /// its first CoreMIDI call can outlast the 500 ms a shutdown waits (`WORKER_STOP_WAIT`), so the
    /// checks wait for the lock, not for the shutdown's answer.
    fn engines_take_wait_for_and_let_go_of_the_lock(path: &Path) {
        let mut other = ChildTest::hold(ENGINES_TEST, path);
        let waiting = Engine::start(midi_on(path));
        let refusal = waiting.midi_refusal();
        assert!(
            matches!(&refusal, Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&written_by(other.pid()))),
            "an engine started while another process holds the lock is refused, naming it: {refusal:?}"
        );
        assert!(!waiting.status().midi_enabled, "a refused engine stays offline");
        assert!(other.let_go(RELEASE_WAIT), "the other process let go and exited");
        let took = within(RELEASE_WAIT, || waiting.status().midi_enabled && waiting.midi_refusal().is_none());
        assert!(
            took,
            "a refused engine opens MIDI once the holder lets go: midi_enabled {}, refusal {:?}",
            waiting.status().midi_enabled,
            waiting.midi_refusal()
        );
        assert!(holder(path).is_some_and(|h| h.starts_with(&written_by(std::process::id()))), "the file names this process");
        waiting.shutdown();
        let after_shutdown = take_within(path, RELEASE_WAIT);
        assert!(after_shutdown.is_ok(), "a shutdown lets go of the lock while the engine's handle lives: {:?}", after_shutdown.err());
        drop(after_shutdown);
        drop(waiting);

        let first = Engine::start(midi_on(path));
        assert!(first.midi_refusal().is_none() && first.status().midi_enabled, "the first engine takes the lock");
        let second = Engine::start(midi_on(path));
        assert!(matches!(second.midi_refusal(), Some(Refused::Held { .. })), "a second engine is refused, in this process as in another");
        assert!(!second.status().midi_enabled);
        second.shutdown();
        drop(first);
        // The last handle can drop on the worker's own thread, where the drop does not wait.
        let after_drop = take_within(path, RELEASE_WAIT);
        assert!(after_drop.is_ok(), "dropping the last handle lets go of the lock: {:?}", after_drop.err());
    }

    /// A refusal says who holds the lock and where; a failure says what failed.
    #[test]
    fn a_refusal_names_the_holder_and_the_file() {
        let path = PathBuf::from("/x/midi.lock");
        let held = Refused::Held { path: path.clone(), holder: Some("pid 7 (ps3300 --headless)".into()) };
        assert_eq!(held.to_string(), "another process drives the synth: pid 7 (ps3300 --headless) holds the MIDI lock /x/midi.lock");
        let unnamed = Refused::Held { path: path.clone(), holder: None };
        assert!(unnamed.to_string().contains("has not said which"));
        let failed = Refused::Failed { path, error: "Permission denied (os error 13)".into() };
        assert!(failed.to_string().contains("could not be taken (Permission denied (os error 13))"));
    }

    /// A file that cannot be a lock (its folder is a file) is a failure, not a lock.
    #[test]
    fn a_lock_that_cannot_be_opened_is_refused() {
        let blocker = temp_lock("not-a-folder");
        std::fs::create_dir_all(blocker.parent().unwrap()).unwrap();
        std::fs::write(&blocker, b"").unwrap();
        let path = blocker.join("midi.lock");
        assert!(matches!(MidiLock::take(&path), Err(Refused::Failed { .. })));
    }
}
