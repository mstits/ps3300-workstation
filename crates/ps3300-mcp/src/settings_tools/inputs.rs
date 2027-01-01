//! Which input each role of the audio hub should have, and the thread that opens the one that is
//! not there. The settings home is the one owner of that wish: the launch, a change made in
//! Settings or by set_settings, and a voice mode asking for the microphone all set it here.
//! Nothing else opens an input for a role on its own account. A take that finds
//! the synth role empty or its input stopped may fill it with the device and channel wished for
//! here (`AudioHub::found_or_opened` asks [`Inputs::may_fill`]); any other stays the take's own.
//! A live input that is not the wished one is a stand-in all the same: its role counts as missing,
//! and the wished one takes its place once it is listed.
//!
//! The thread `ps3300-hub-inputs` looks every [`LOOK`]. While each wished input delivers, a look
//! reads a few atomics and asks macOS nothing. While one is missing it lists the devices, slower
//! after the first minute and after a slow answer, and opens the input when its device is listed.
//! An input that was open comes back only on the device of the same full name, so a pulled cable
//! never moves a role to another device. Two devices of one name cannot be told apart, so while
//! fewer of that name are listed than when it opened, it waits ([`Had::listed`]). When the synth
//! input opens and the settings turn the call output on, that starts too.
//!
//! It polls because cpal 0.16 has no notice of a device change, and CoreAudio's own (a property
//! listener) takes `unsafe` code, which this workspace forbids.
//!
//! The wait for one input ends when:
//! - its device is listed and it opens, or it delivers again by itself, or a take has opened that
//!   device and channel;
//! - Settings or set_settings turns the role off or names another input, whose wait then starts;
//! - a replay takes the microphone, until the replay ends.
//!
//! The looking ends when:
//! - the home is dropped, at most one [`LOOK`] later;
//! - [`SettingsHome::stop_inputs`] is called: the `--mcp-stdio` bridge's own engine stopped, at a
//!   handover to the window or at the session's end. An input still opening then is closed;
//! - the process exits, which waits for none of this.
//!
//! It goes on through a hung CoreAudio (`ps3300_audio::door` holds back every later call, so no
//! threads pile up), a PANIC, and a failed open, which it tries again after a growing pause.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use ps3300_audio::call::{self, CallConfig};
use ps3300_audio::door::Door;
use ps3300_audio::hub::{self, HubInput, InputDevice, PREFERRED_INPUT, Role, Switched};
use ps3300_core::settings::{AudioInput, CallOutput};
use serde::Serialize;

use super::SettingsHome;
use crate::poison::lock;

/// How often the inputs are looked at.
const LOOK: Duration = Duration::from_secs(3);
/// How often the devices are listed once an input has been missing for [`EAGER`].
const LATER: Duration = Duration::from_secs(10);
const EAGER: Duration = Duration::from_secs(60);
/// A listing that took long is not asked for again before this many times as long has gone by, up
/// to [`SLOWEST`].
const REST: u32 = 20;
const SLOWEST: Duration = Duration::from_secs(30);
/// The longest pause between two tries at a device that is listed and does not open.
const LONGEST_PAUSE: Duration = Duration::from_secs(60);
/// How many looks find no call output device before the refusal is logged and the looking for it
/// ends: about a minute.
const CALL_LOOKS: u32 = 20;
/// How many times a call output whose device is there may be refused before it is left off.
const CALL_REFUSALS: u32 = 3;

/// An input that is wished for and not there, in words.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Waiting {
    /// "synth" or "mic".
    pub input: &'static str,
    /// The device waited for.
    pub device: String,
    pub why: String,
    pub for_seconds: u64,
    /// All of it as one line for a person.
    pub says: String,
}

struct Away {
    since: Instant,
    why: String,
    logged: bool,
}

/// The device an input was last open on.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Had {
    /// Its full name.
    pub(super) name: String,
    /// How many devices of that name were listed as it opened; 0 when no list was read for it.
    listed: usize,
}

/// What one role should have.
#[derive(Default)]
struct Wish {
    want: Option<AudioInput>,
    /// Counts the choices, so an opening begun for an older one finds out.
    choice: u64,
    /// What it was last open on since the latest choice.
    had: Option<Had>,
    away: Option<Away>,
    /// Failed tries at a device that is listed, and when the next is due.
    failed: u32,
    again: Option<Instant>,
    /// The input this home put in the hub.
    put: Weak<HubInput>,
}

/// The call output waiting for the synth input or for its own device.
#[derive(Default)]
struct CallWish {
    want: Option<CallOutput>,
    choice: u64,
    pending: bool,
    looks: u32,
    refused: u32,
}

#[derive(Default)]
struct State {
    wishes: [Wish; 2],
    call: CallWish,
    list_at: Option<Instant>,
}

/// The part of a settings home this module owns.
pub(super) struct Inputs {
    state: Mutex<State>,
    /// The run of the looking thread that is on; a stop or another start moves it on.
    run: AtomicU64,
    /// The door the device lists go through, for why they came back empty.
    door: Mutex<Arc<Door>>,
}

/// What to open at launch besides the synth input.
#[derive(Debug, Clone, Copy, Default)]
pub struct AtLaunch {
    pub mic: bool,
    pub call_output: bool,
}

/// A run of the looking thread, for [`SettingsHome::stop_inputs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Looking(u64);

/// A wished input found missing at one look.
struct Missing {
    role: Role,
    choice: u64,
    want: AudioInput,
    had: Option<Had>,
}

fn at(role: Role) -> usize {
    usize::from(role == Role::Mic)
}

/// Whether an input on `device` and the 0-based `channel` is the one `role` should have, as far as
/// can be told without the device list. A name in the settings that is only part of `device` may
/// stand for another device that is listed too, so it takes a list to say yes to that.
pub(super) fn is_it(role: Role, want: &AudioInput, had: Option<&Had>, device: &str, channel: u16) -> bool {
    channel + 1 == want.channel.max(1)
        && match (had, &want.device, role) {
            (Some(had), ..) => had.name == device,
            (None, Some(name), _) => name == device,
            (None, None, Role::Synth) => hub::is_synth_interface(device),
            (None, None, Role::Mic) => !hub::is_synth_interface(device),
        }
}

/// The listed device to open for `role`: the one it was open on when there was one, else the one
/// `want` names. `outputs` are the call output's devices ([`hub::voice_input`]).
pub(super) fn target(role: Role, want: &AudioInput, had: Option<&Had>, list: &[InputDevice], outputs: &[String]) -> Result<Had, String> {
    if list.is_empty() {
        return Err("macOS lists no audio inputs".into());
    }
    let names = || list.iter().map(|d| d.name.as_str());
    let count = |name: &str| names().filter(|n| *n == name).count();
    let found = match (had, &want.device, role) {
        (Some(had), ..) => match count(&had.name) {
            0 => None,
            n if n < had.listed => {
                return Err(format!(
                    "macOS lists {n} of the {} devices of that name and gives no way to tell which. If it is the one you want, turn this input off in Settings and pick it again",
                    had.listed
                ));
            }
            _ => Some(had.name.clone()),
        },
        (None, Some(hint), _) => hub::named(hint, names()).map(str::to_owned),
        (None, None, Role::Synth) => hub::named(PREFERRED_INPUT, names()).map(str::to_owned),
        (None, None, Role::Mic) => Some(hub::voice_input(list, outputs)?),
    };
    found.map(|name| Had { listed: count(&name), name }).ok_or_else(|| "macOS does not list it".into())
}

fn label(role: Role, want: Option<&AudioInput>, had: Option<&Had>) -> String {
    match (had.map(|h| h.name.as_str()).or(want.and_then(|w| w.device.as_deref())), role) {
        (Some(name), _) => name.to_owned(),
        (None, Role::Synth) => "microAUDIO (22 or 722)".into(),
        (None, Role::Mic) => "(any microphone)".into(),
    }
}

impl Inputs {
    pub(super) fn new(synth: Option<AudioInput>) -> Self {
        let state = State { wishes: [Wish { want: synth, ..Default::default() }, Wish::default()], ..Default::default() };
        Self { state: Mutex::new(state), run: AtomicU64::new(0), door: Mutex::new(Door::system()) }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state, "wished inputs")
    }

    /// `want` is `role`'s from now on. Returns the device it was open on, when it is the same wish.
    pub(super) fn choose(&self, role: Role, want: Option<&AudioInput>) -> Option<Had> {
        let mut s = self.state();
        let w = &mut s.wishes[at(role)];
        let had = w.had.take().filter(|_| w.want.as_ref() == want);
        *w = Wish { want: want.cloned(), choice: w.choice + 1, had: had.clone(), put: w.put.clone(), ..Default::default() };
        s.list_at = None;
        had
    }

    /// The choice made last for `role` is open as `input`, on `device`.
    pub(super) fn chosen_is_open(&self, role: Role, input: &Arc<HubInput>, device: Option<&Had>) {
        let mut s = self.state();
        let w = &mut s.wishes[at(role)];
        (w.had, w.away, w.put) = (Some(Had::of(input, device)), None, Arc::downgrade(input));
        if role == Role::Synth {
            s.call.wait();
        }
    }

    /// What `role` should have.
    #[cfg(test)]
    pub(super) fn wished(&self, role: Role) -> Option<AudioInput> {
        self.state().wishes[at(role)].want.clone()
    }

    /// Whether a take's own input on `device` and the 0-based `channel` may be the synth input. With
    /// none wished for since the launch, as with --no-audio-hub, the first take's is; turned off
    /// since, the role stays empty.
    pub(super) fn may_fill(&self, device: &str, channel: u16) -> bool {
        let s = self.state();
        let w = &s.wishes[at(Role::Synth)];
        let twins = w.had.as_ref().is_some_and(|h| h.listed > 1);
        w.want.as_ref().map_or(w.choice == 0, |want| !twins && is_it(Role::Synth, want, w.had.as_ref(), device, channel))
    }

    /// The device the settings send the call output to, while they have it on.
    fn call_wished(&self) -> Option<String> {
        self.state().call.want.as_ref().filter(|c| c.on).and_then(|c| c.device.clone())
    }

    pub(super) fn choose_call(&self, c: &CallOutput) {
        let mut s = self.state();
        s.call = CallWish { want: Some(c.clone()), choice: s.call.choice + 1, ..Default::default() };
    }

    /// The call output chosen last did not start and none plays: it starts once it can.
    pub(super) fn call_waits(&self) {
        self.state().call.wait();
    }
}

impl Had {
    /// `name`, with no list read for it.
    pub(super) fn unlisted(name: String) -> Self {
        Self { name, listed: 0 }
    }

    /// The device `input` opened on, counted as `device` was when that is the one.
    fn of(input: &HubInput, device: Option<&Had>) -> Self {
        let same = device.filter(|d| d.name == input.device);
        Self { name: input.device.clone(), listed: same.map_or(0, |d| d.listed) }
    }
}

impl CallWish {
    fn wait(&mut self) {
        (self.pending, self.looks, self.refused) = (self.want.as_ref().is_some_and(|c| c.on), 0, 0);
    }
}

impl SettingsHome {
    /// Look after the inputs from now on: open the synth input this run's settings name, with
    /// `also` the microphone and then the call output, and open again what goes missing, on a
    /// thread of its own. A run started before this one ends.
    pub fn start_inputs(self: &Arc<Self>, also: AtLaunch) -> Looking {
        self.wish(also);
        let run = self.inputs.run.fetch_add(1, Ordering::SeqCst) + 1;
        let home = Arc::downgrade(self);
        let spawned = std::thread::Builder::new().name("ps3300-hub-inputs".into()).spawn(move || {
            loop {
                {
                    let Some(home) = home.upgrade() else { return };
                    let on = || home.inputs.run.load(Ordering::SeqCst) == run;
                    if !on() {
                        return;
                    }
                    home.look(Instant::now(), &on);
                }
                std::thread::sleep(LOOK);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("audio hub: no input is opened, now or later: no thread to look for them ({e})");
        }
        Looking(run)
    }

    /// Wish for what `also` names besides the synth input, as this run's settings have it. A choice
    /// made since the launch stands.
    fn wish(&self, also: AtLaunch) {
        let running = self.running();
        let mut s = self.inputs.state();
        let mic = &mut s.wishes[at(Role::Mic)];
        if also.mic && mic.choice == 0 {
            mic.want = running.mic_input;
        }
        if also.call_output && s.call.choice == 0 {
            s.call.want = Some(running.call_output);
            s.call.wait();
        }
    }

    /// End the looking `run` began, if it is still on, and close the inputs this home put in the
    /// hub. It waits for no device that is still opening: that one is closed when it has opened.
    pub fn stop_inputs(&self, run: Looking) {
        if self.inputs.run.compare_exchange(run.0, run.0 + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            Role::ALL.into_iter().for_each(|r| self.close_put(r));
        }
    }

    /// Close the input in `role` when this home put it there.
    fn close_put(&self, role: Role) {
        let put = {
            let mut s = self.inputs.state();
            let w = &mut s.wishes[at(role)];
            w.away = None;
            w.put.upgrade()
        };
        if let (Some(put), Some(now)) = (put, self.hub().input(role))
            && Arc::ptr_eq(&put, &now)
        {
            self.hub().close(role);
            tracing::info!("audio hub: closed the {} input {}", role.name(), now.device);
        }
    }

    /// Take `door` for the one `Reach::list` goes through, in place of this machine's: a test's own,
    /// for a list that hangs or that another test's call must not hold up.
    pub fn set_door(&self, door: Arc<Door>) {
        *lock(&self.inputs.door, "audio door") = door;
    }

    /// The inputs wished for and not there, found by the last look. It waits for no device.
    pub fn waiting(&self) -> Vec<Waiting> {
        let s = self.inputs.state();
        let missing = Role::ALL.into_iter().filter_map(|role| {
            let w = &s.wishes[at(role)];
            let a = w.away.as_ref().filter(|a| !a.why.is_empty())?;
            let device = label(role, w.want.as_ref(), w.had.as_ref());
            let hung = lock(&self.inputs.door, "audio door").stuck();
            let end = if hung.is_some() { " If it stays so, quit this program and open it again." } else { "" };
            let why = hung.unwrap_or_else(|| a.why.clone());
            let says = format!("Waiting for the {} input {device}: {why}. It opens by itself when it is there.{end}", role.name());
            Some(Waiting { input: role.name(), device, why, for_seconds: a.since.elapsed().as_secs(), says })
        });
        missing.collect()
    }

    /// The line [`Self::waiting`] has for `role`.
    pub fn waiting_for(&self, role: Role) -> Option<String> {
        self.waiting().into_iter().find(|w| w.input == role.name()).map(|w| w.says)
    }

    /// The synth input the settings name, as a device and its 1-based channel, while the hub's is
    /// another one or none is open.
    pub fn synth_changes_to(&self) -> Option<(String, u16)> {
        let now = self.hub().input(Role::Synth).filter(|i| i.is_open());
        let s = self.inputs.state();
        let w = &s.wishes[at(Role::Synth)];
        let want = w.want.as_ref()?;
        let there = now.is_some_and(|i| is_it(Role::Synth, want, w.had.as_ref(), &i.device, i.channel));
        (!there).then(|| (label(Role::Synth, Some(want), w.had.as_ref()), want.channel.max(1)))
    }

    /// Whether a temporary input holds the role.
    fn lent(&self, role: Role) -> bool {
        match role {
            #[cfg(test)]
            Role::Synth if self.in_demo() => true,
            Role::Synth => false,
            Role::Mic => crate::policy_tools::mic_is_replayed(self.hub()).1,
        }
    }

    /// Whether the synth input was one of several devices of its name. Only a look, which counts
    /// them, then opens it again.
    pub(crate) fn synth_has_a_twin(&self) -> bool {
        self.inputs.state().wishes[at(Role::Synth)].had.as_ref().is_some_and(|h| h.listed > 1)
    }

    /// The devices the call output plays to, or will once it can: no microphone with no name.
    pub(super) fn call_outputs(&self) -> Vec<String> {
        self.hub().call_device().into_iter().chain(self.inputs.call_wished()).collect()
    }

    /// One look, at `now`, that goes on while `on` holds.
    pub(super) fn look(&self, now: Instant, on: &dyn Fn() -> bool) {
        let missing = self.find_missing(now);
        if !missing.is_empty() && self.inputs.state().list_at.is_none_or(|t| t <= now) {
            let asked = Instant::now();
            let list = self.devices();
            let took = asked.elapsed();
            let hung = if list.is_empty() { lock(&self.inputs.door, "audio door").stuck() } else { None };
            {
                let mut s = self.inputs.state();
                let eager = missing.iter().any(|m| {
                    s.wishes[at(m.role)].away.as_ref().is_some_and(|a| now.saturating_duration_since(a.since) < EAGER)
                });
                let pace = if eager { LOOK } else { LATER };
                s.list_at = Some(now + pace.max((took * REST).min(SLOWEST)));
            }
            let outputs = self.call_outputs();
            for m in &missing {
                let found = hung.clone().map_or_else(|| target(m.role, &m.want, m.had.as_ref(), &list, &outputs), Err);
                match found {
                    Err(why) => self.still_missing(m, why, None),
                    Ok(device) => self.bring_back(m, &device, now, on),
                }
            }
        }
        self.look_at_call(on);
    }

    /// The wished inputs that are not there; the waits of the others end.
    fn find_missing(&self, now: Instant) -> Vec<Missing> {
        let mut missing = Vec::new();
        for role in Role::ALL {
            let lent = self.lent(role);
            let input = self.hub().input(role);
            let mut s = self.inputs.state();
            let w = &mut s.wishes[at(role)];
            let Some(want) = w.want.clone().filter(|_| !lent) else {
                w.away = None;
                continue;
            };
            if let Some(i) = input.as_ref().filter(|i| i.is_live() && is_it(role, &want, w.had.as_ref(), &i.device, i.channel)) {
                w.had = Some(Had::of(i, w.had.as_ref()));
                if let Some(a) = w.away.take().filter(|a| a.logged) {
                    tracing::warn!("audio hub: the {} input is back: {} delivers again after {} s", role.name(), i.device, a.since.elapsed().as_secs());
                }
                continue;
            }
            let stopped = input.and_then(|i| i.not_live_reason());
            w.away.get_or_insert_with(|| Away { since: now, why: stopped.unwrap_or_default(), logged: false });
            missing.push(Missing { role, choice: w.choice, want, had: w.had.clone() });
        }
        missing
    }

    /// `m` is not back: keep why, and log it the first time. `again` is when to try its device
    /// next, when that is there.
    fn still_missing(&self, m: &Missing, why: String, again: Option<Instant>) {
        let mut s = self.inputs.state();
        let w = &mut s.wishes[at(m.role)];
        if w.choice != m.choice {
            return;
        }
        (w.failed, w.again) = if again.is_some() { (w.failed + 1, again) } else { (0, None) };
        let Some(a) = &mut w.away else { return };
        if !a.logged {
            let device = label(m.role, Some(&m.want), m.had.as_ref());
            tracing::warn!("audio hub: the {} input {device} is missing: {why}. It opens by itself when it is there", m.role.name());
        }
        (a.logged, a.why) = (true, why);
    }

    /// Open `m` on `device`, which is listed.
    fn bring_back(&self, m: &Missing, device: &Had, now: Instant, on: &dyn Fn() -> bool) {
        let failed = {
            let s = self.inputs.state();
            let w = &s.wishes[at(m.role)];
            if w.choice != m.choice || w.again.is_some_and(|t| t > now) {
                return;
            }
            w.failed
        };
        let input = match self.open_wished(m, &device.name, on) {
            Ok(Some(input)) => input,
            Ok(None) => return,
            Err(why) => return self.still_missing(m, why, Some(now + (LOOK * 2u32.pow(failed.min(5))).min(LONGEST_PAUSE))),
        };
        {
            let mut s = self.inputs.state();
            let w = &mut s.wishes[at(m.role)];
            w.put = Arc::downgrade(&input);
            if w.choice == m.choice {
                let what = format!("{} channel {} at {} Hz", input.device, input.channel + 1, input.sample_rate);
                match w.away.take().filter(|a| a.logged) {
                    Some(a) => tracing::warn!("audio hub: the {} input is back after {} s: {what}", m.role.name(), a.since.elapsed().as_secs()),
                    None => tracing::info!("audio hub: the {} input is open: {what}", m.role.name()),
                }
                (w.had, w.failed, w.again) = (Some(device.clone()), 0, None);
                if m.role == Role::Synth {
                    s.call.wait();
                }
                let mut running = lock(&self.running, "running settings");
                match m.role {
                    Role::Synth => running.synth_input = Some(m.want.clone()),
                    Role::Mic => running.mic_input = Some(m.want.clone()),
                }
            }
        }
        // Stopped between the last check and the hub taking it: the stop did not see this one.
        if !on() {
            self.close_put(m.role);
        }
    }

    /// `device` opened and in the hub, or `None` when the wish, the role or this run has gone to
    /// someone else since. A choice made or a stop between the last check and the hub taking the
    /// input finds it there: the choice waits for `AudioHub::opening` and then replaces it, and
    /// [`Self::bring_back`] closes it for the stop.
    fn open_wished(&self, m: &Missing, device: &str, on: &dyn Fn() -> bool) -> Result<Option<Arc<HubInput>>, String> {
        let _one = self.hub().opening();
        let stale = || !on() || self.inputs.state().wishes[at(m.role)].choice != m.choice;
        if stale() || self.lent(m.role) {
            return Ok(None);
        }
        if let Some(why) = self.hub().call_feedback(device) {
            return Err(why);
        }
        let over = RefCell::new(false);
        // A replay takes the role without `AudioHub::opening`, so its own lock is held as well.
        let replay = RefCell::new(None);
        let open = |hint: Option<&str>, channel: u16| {
            let input = (self.reach.open)(hint, channel)?;
            if input.device != device {
                input.close();
                return Err(format!("macOS opened {} in its place", input.device));
            }
            let gone = stale() || (m.role == Role::Mic && replay.borrow_mut().insert(crate::policy_tools::mic_is_replayed(self.hub())).1);
            if gone {
                *over.borrow_mut() = true;
                input.close();
                return Err("no longer wanted".into());
            }
            Ok(input)
        };
        match self.hub().switch(m.role, Some((Some(device), m.want.channel.saturating_sub(1))), &open) {
            Ok(Switched::Opened(i) | Switched::Kept(i)) => Ok(Some(i)),
            Ok(Switched::Closed) => Ok(None),
            Err(_) if *over.borrow() => Ok(None),
            Err(why) => Err(why),
        }
    }

    /// Start the call output once the synth input delivers and its own device is listed.
    fn look_at_call(&self, on: &dyn Fn() -> bool) {
        let (c, choice, looks) = {
            let mut s = self.inputs.state();
            if s.call.pending && self.hub().call_output().is_some() {
                s.call.pending = false;
            }
            // With no synth input wished for it is tried at once, for the refusal in its status.
            let waits = s.wishes[at(Role::Synth)].want.is_some() && !self.hub().input(Role::Synth).is_some_and(|i| i.is_live());
            match &s.call.want {
                Some(c) if s.call.pending && !waits => (c.clone(), s.call.choice, s.call.looks),
                _ => return,
            }
        };
        let devices = self.call_devices();
        let listed = (devices.list)();
        if call::resolve_output(c.device.as_deref(), &listed).is_err() && looks < CALL_LOOKS {
            let mut s = self.inputs.state();
            // An hour of no answer is no minute without the device.
            if s.call.choice == choice && !(listed.is_empty() && lock(&self.inputs.door, "audio door").stuck().is_some()) {
                s.call.looks += 1;
            }
            return;
        }
        let _one = self.hub().opening();
        if !on() || self.inputs.state().call.choice != choice {
            return;
        }
        let config = CallConfig { device: c.device.clone(), voice_mix: c.voice_mix, level: c.level };
        // A refusal is logged and kept in the call status by the hub.
        let started = self.hub().start_call(&config, devices).is_ok();
        let mut s = self.inputs.state();
        if s.call.choice != choice {
            return;
        }
        s.call.refused += if s.wishes[at(Role::Synth)].want.is_some() { 1 } else { CALL_REFUSALS };
        s.call.pending = !started && looks < CALL_LOOKS && s.call.refused < CALL_REFUSALS;
        if started {
            lock(&self.running, "running settings").call_output = c;
        }
    }
}

#[cfg(test)]
#[path = "inputs_tests.rs"]
mod tests;
