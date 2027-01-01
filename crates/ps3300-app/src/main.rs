//! PS-3300 Workstation: a desktop app and MCP server for the Korg PS-3300 FS.
//!
//! Modes:
//! - default: GUI plus the MCP HTTP server on 127.0.0.1:<port>.
//! - `--headless`: engine plus the MCP HTTP server, no window.
//! - `--mcp-stdio`: MCP over stdin/stdout for agent clients. Proxies to a
//!   running GUI when one answers on <port>, otherwise runs its own engine.
//! - `--spike <name>`: one Phase 0 hardware spike, then exit. Refuses to run
//!   while anything answers on <port> (see `spike`).
//! - `--hub-soak <minutes>`: watch the audio hub's synth input and report its
//!   overrun counters, then exit. Opens no MIDI port.
//!
//! One process drives the synth: every engine with MIDI on takes the MIDI lock before a port opens
//! (`ps3300_midi::authority`), and one that finds it held stays offline, logs who
//! holds it, and takes the synth when that process lets go. The GUI also puts that in its title,
//! kept current as the holder changes or lets go, with why it serves no MCP when its port is
//! taken. A spike does not start while another process holds the lock, and says which.
//!
//! The GUI and `--headless` open the audio hub's synth input at launch (and a
//! microphone with `--mic-input`), so `capture_last` and the level guard have
//! audio from the start. `--mcp-stdio` opens the synth input when its own engine
//! starts (never with `--no-midi` or `--no-audio-hub`) and closes it when that
//! engine hands the synth to the GUI. An input that is not there, or goes away,
//! opens by itself once it is (`settings_tools::inputs`).
//!
//! SIGINT, SIGTERM and SIGHUP (ctrl-c, a kill, the terminal or the agent client
//! that started it closing) end every mode that drives the synth the way closing
//! it does: each engine sends its PANIC and its MIDI worker releases the synth
//! before the process exits. `--headless` then stops its HTTP server and
//! returns; the GUI, `--mcp-stdio` and `--spike` exit with 128 plus the signal's
//! number, as a shell reports a process the signal ended. `--mcp-stdio` closes a
//! recording its engine makes first, unless a second signal comes. Without the handlers
//! a signal ended the process with its notes held on the synth. SIGINT to a
//! `--spike` is the spike's own: it stops at its next pause and puts the edit
//! buffer back and reads it back first, then exits with 130 (`spike::CtrlC`).
//! When the spike's own listener is not there to count a SIGINT, a fallback
//! ends the spike as SIGINT ends every other mode (`spike_sigint_fallback`).
//!
//! Every mode runs the startup sweep of old takes, search logs and slot
//! backups before it serves (`StartupSweep`).
//!
//! Stdout belongs to the MCP transport. Every log line goes to stderr.

mod app;
mod cables_ui;
mod cli_call;
#[allow(dead_code, reason = "the Stage pages draw with it, and none does yet")]
mod colour;
mod echo_ui;
mod motion_review;
#[path = "app/settings_ui.rs"]
mod settings_ui;
#[cfg(test)]
mod snapshot_tests;
mod spike;
mod widgets;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak, mpsc};
use std::time::Duration;

use anyhow::Context as _;
use clap::Parser;
use eframe::egui;
use ps3300_audio::hub::{self, HubInput};
use ps3300_core::preset::PresetLibrary;
use ps3300_core::settings::{Flags, Settings, ToolList};
use ps3300_mcp::server::ToolProfile;
use ps3300_mcp::scene_tools::{self, SceneDesk};
use ps3300_mcp::settings_tools::inputs::AtLaunch;
use ps3300_mcp::settings_tools::{self, SettingsHome};
use ps3300_mcp::{Ps3300McpServer, http, stdio};
use ps3300_midi::authority::{self, Refused};
use ps3300_midi::engine::WORKER_STOP_WAIT;
use ps3300_midi::{Engine, EngineConfig, WireLayout};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
#[command(name = "ps3300", version = ps3300_mcp::BUILD_VERSION, about = "PS-3300 Workstation: a desktop app and MCP server for the Korg PS-3300 FS")]
struct Cli {
    /// A tool call, a resource or the tool list from the shell, printed as JSON (`cli_call`).
    /// With none, a mode below runs: the window by default.
    #[command(subcommand)]
    command: Option<cli_call::Command>,
    /// Serve MCP over stdin/stdout to a client that starts this program (see docs/clients.md).
    #[arg(long)]
    mcp_stdio: bool,
    /// Run the engine and the MCP HTTP server without a window.
    #[arg(long, conflicts_with = "mcp_stdio")]
    headless: bool,
    /// Port of the local MCP HTTP server (Streamable HTTP at /mcp). Default: the saved setting, else 3300.
    #[arg(long)]
    port: Option<u16>,
    /// MIDI port name or substring to use instead of auto-detecting "PS-3300".
    #[arg(long, value_name = "NAME")]
    midi_port: Option<String>,
    /// Preset library folder. Defaults to ./presets or the one next to the binary.
    #[arg(long, value_name = "DIR")]
    presets_dir: Option<PathBuf>,
    /// Keep this process's MIDI ports closed. Forwarded calls can still reach a connected window.
    #[arg(long)]
    no_midi: bool,
    /// The synth's Global MIDI channel (MIDI channel setting mode: power on holding SHIFT). Default: the saved
    /// setting, else 1.
    #[arg(long, value_name = "1-16", value_parser = clap::value_parser!(u8).range(1..=16))]
    global_channel: Option<u8>,
    /// The synth has Multi-channel MIDI off (Global mode PROG 11): send panel edits as NRPN on the Global channel.
    #[arg(long)]
    single_channel: bool,
    /// Run one Phase 0 hardware spike and exit. The app must not be running: it owns the synth.
    #[arg(long, value_enum, value_name = "NAME", conflicts_with_all = ["mcp_stdio", "headless"])]
    spike: Option<spike::SpikeName>,
    /// Folder for spike results (JSON, WAV, .syx). Default ./spike-out.
    #[arg(long, value_name = "DIR", requires = "spike")]
    out: Option<PathBuf>,
    /// The archaeology probe's time limit for the whole run, minutes. Default 150.
    #[arg(long, value_name = "MINUTES", requires = "spike", value_parser = clap::value_parser!(u32).range(1..=600))]
    max_minutes: Option<u32>,
    /// Run only the archaeology items whose id starts with one of these, comma separated
    /// (for example `limits/attack-gate`). The preflight and the restore still run.
    #[arg(long, value_name = "IDS", requires = "spike", value_delimiter = ',')]
    only: Vec<String>,
    /// Audio input the synth is patched into, by name or part of it: the audio hub's synth input, and what a
    /// spike or a hub soak records. Default: the saved Synth audio input, else the microAUDIO. With that one
    /// not plugged in nothing is opened in its place, since the system's own input is a microphone.
    #[arg(long, value_name = "NAME")]
    audio_input: Option<String>,
    /// Channel of that input, 1-based. Default: the saved channel, else 1.
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=64))]
    audio_channel: Option<u16>,
    /// Skip the synth input and saved microphone at launch. The window and --headless still honor
    /// --mic-input. A client has to name the input it measures on, and needs "Allow recording" in the window
    /// to open it.
    #[arg(long)]
    no_audio_hub: bool,
    /// A microphone input the audio hub also keeps open (GUI and --headless), by name or part of it.
    #[arg(long, value_name = "NAME")]
    mic_input: Option<String>,
    /// Channel of the microphone input, 1-based. Default: the saved channel, else 1.
    #[arg(long, value_name = "N", requires = "mic_input", value_parser = clap::value_parser!(u16).range(1..=64))]
    mic_channel: Option<u16>,
    /// Watch the audio hub's synth input for this many minutes, log its overrun counters every minute, and exit
    /// (status 0 when it stayed clean). Opens no MIDI port. The hub's exit check is 60 minutes with zero overruns.
    #[arg(long, value_name = "MINUTES", conflicts_with_all = ["mcp_stdio", "headless", "spike"],
          value_parser = clap::value_parser!(u32).range(1..=1440))]
    hub_soak: Option<u32>,
    /// The MCP tools to list: "core" for fifteen (control, the patch, undo, a chord, the stop, jobs,
    /// measure, listen and the presets) or "all", the default. Overrides PS3300_TOOLS.
    #[arg(long, value_name = "PROFILE")]
    tools: Option<String>,
    /// The profile `tools` and PS3300_TOOLS give, read once in `main` (`ToolProfile::resolve`).
    #[arg(skip)]
    profile: ToolProfile,
    /// The saved settings as read once in `main` (the defaults until then). A flag given above
    /// wins over its setting for this run, and the file is not written ([`Cli::running`]).
    #[arg(skip)]
    saved: Settings,
}

impl Cli {
    /// The flags given that stand for a saved setting ([`with_environment`] adds the variables).
    fn flags(&self) -> Flags {
        Flags {
            midi_port: self.midi_port.clone(),
            global_channel: self.global_channel,
            single_channel: self.single_channel,
            synth_input_off: self.no_audio_hub,
            synth_input_device: self.audio_input.clone(),
            synth_input_channel: self.audio_channel,
            mic_input_device: self.mic_input.clone(),
            mic_input_channel: self.mic_channel,
            presets_dir: self.presets_dir.clone(),
            mcp_port: self.port,
            tool_profile: self.tools.as_deref().and_then(|t| match t.trim().to_ascii_lowercase().as_str() {
                "core" => Some(ToolList::Core),
                "all" => Some(ToolList::All),
                _ => None,
            }),
            disk_budget_mb: None,
            save_dirs: None,
        }
    }

    /// The settings this run uses: the saved ones with the flags given over them.
    fn running(&self) -> Settings {
        self.saved.with_flags(&self.flags())
    }

    /// The MCP HTTP port this run serves or proxies to.
    fn mcp_port(&self) -> u16 {
        self.running().mcp_port
    }
}

/// `flags` with the environment variables that stand for a setting: PS3300_TOOLS when `--tools`
/// was not given, PS3300_DISK_BUDGET_MB and PS3300_SAVE_DIRS. Each wins over the saved setting
/// for this run, as a flag does. A budget that is no whole number is left to the disk budget's
/// own reader, which says so.
fn with_environment(mut flags: Flags) -> Flags {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    if flags.tool_profile.is_none() {
        flags.tool_profile = var(ps3300_mcp::server::PROFILE_ENV).and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
            "core" => Some(ToolList::Core),
            "all" => Some(ToolList::All),
            _ => None,
        });
    }
    flags.disk_budget_mb = var(ps3300_mcp::retention::BUDGET_ENV).and_then(|v| v.trim().parse().ok());
    flags.save_dirs = std::env::var_os(ps3300_core::save_jail::SAVE_DIRS_ENV).map(|v| std::env::split_paths(&v).collect());
    flags
}

/// The tool profile: `--tools`, else PS3300_TOOLS, else the saved setting, else every tool.
fn resolve_profile(cli: &Cli) -> Result<ToolProfile, String> {
    let env_set = std::env::var(ps3300_mcp::server::PROFILE_ENV).is_ok_and(|v| !v.trim().is_empty());
    if cli.tools.is_none() && !env_set && cli.saved.tool_profile == ToolList::Core {
        let all = Ps3300McpServer::tool_definitions();
        let listed = ToolProfile::Core.filter(all.clone()).len();
        tracing::info!("tool profile: core from the saved settings, {listed} of {} tools listed", all.len());
        return Ok(ToolProfile::Core);
    }
    ToolProfile::resolve(cli.tools.as_deref())
}

/// The person's copy of the presets an installed app carries in `Contents/Resources/presets`,
/// brought up to date; `None` when this is no such app. What was copied is logged.
fn bundled_presets() -> Option<PathBuf> {
    let carried = ps3300_core::paths::app_resource("presets")?;
    let home = ps3300_core::paths::app_data_dir()?;
    let dir = home.join("presets");
    match ps3300_core::bundled::copy_out(&carried, &dir, &home.join("presets-installed.json")) {
        Ok(d) => {
            if !d.added.is_empty() || !d.updated.is_empty() {
                tracing::info!("presets: {} added and {} updated in {}", d.added.len(), d.updated.len(), dir.display());
            }
            if !d.kept.is_empty() {
                tracing::info!("presets: left as you have them, though the app carries others by these names: {}", d.kept.join(", "));
            }
            Some(dir)
        }
        Err(e) => {
            tracing::warn!("presets: {} could not be brought up to date ({e})", dir.display());
            Some(if dir.is_dir() { dir } else { carried })
        }
    }
}

/// The presets folder: the one named, else the checkout's around the current folder or the
/// program, else an installed app's, else `presets` here.
fn find_presets_dir(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir;
    }
    let has_presets = |p: &Path| p.join("presets").is_dir();
    if let Ok(cwd) = std::env::current_dir()
        && let Some(root) = cwd.ancestors().find(|p| has_presets(p))
    {
        return root.join("presets");
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(root) = exe.ancestors().find(|p| has_presets(p))
    {
        return root.join("presets");
    }
    bundled_presets().unwrap_or_else(|| PathBuf::from("presets"))
}

fn log_filter(cli: &Cli, read: impl Fn(&str) -> Option<String>) -> tracing_subscriber::EnvFilter {
    let window = !cli.mcp_stdio && !cli.headless && cli.spike.is_none() && cli.hub_soak.is_none();
    read(if window { "PS3300_LOG" } else { "RUST_LOG" })
        .filter(|value| !value.trim().is_empty())
        .and_then(|s| tracing_subscriber::EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new("info"))
}

fn init_tracing(cli: &Cli) {
    let filter = log_filter(cli, |key| std::env::var(key).ok());
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).with_env_filter(filter).init();
}

fn initial_call_privacy(home: &SettingsHome) {
    // Every process starts closed, including the first launch and the stdio bridge.
    home.hub().set_call_private(true);
}

/// The process's settings home, read once, before any mode or subcommand: a flag or variable
/// given wins over its setting for this run only, and nothing here writes the file. Every engine
/// this process starts, the bridge's own included, answers the settings tools from it, and the
/// disk budget and save folders read what it loaded.
fn settings_home(cli: &mut Cli) -> Arc<SettingsHome> {
    let home = SettingsHome::for_user(&with_environment(cli.flags()), Arc::new(|saved: Option<&Path>| find_presets_dir(saved.map(Path::to_path_buf))));
    initial_call_privacy(&home);
    settings_tools::install(home.clone());
    cli.saved = home.at_launch().clone();
    home
}

/// How long `--headless` waits for its HTTP server, and then for its runtime's tasks, to stop.
const HEADLESS_STOP_WAIT: Duration = Duration::from_secs(2);

/// The signals a mode's own stop handling leaves to [`exit_for_signal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitOn {
    /// SIGINT, SIGTERM and SIGHUP: the GUI, `--headless` and `--mcp-stdio`.
    EveryStop,
    /// SIGTERM and SIGHUP only, for `--spike`: a running spike owns SIGINT (`spike::CtrlC`). It
    /// stops at its next pause and puts the edit buffer back before the process exits. tokio
    /// hands one SIGINT to every listener in the process (tokio 1.54.1, `Registry::broadcast` in
    /// src/signal/registry.rs), so a SIGINT listener here as well ended the process in the middle
    /// of that restore. The spike's fallback ([`spike_sigint_fallback`]) listens too, and acts only
    /// when the spike's own listener has counted no SIGINT.
    TermAndHup,
}

/// The first of SIGINT, SIGTERM and SIGHUP to arrive, by name and number. Listening replaces each
/// one's default action (end the process at once) for the rest of the process's life, so the
/// caller must end the process once this returns.
async fn stop_signal() -> std::io::Result<(&'static str, i32)> {
    stop_signal_of(ExitOn::EveryStop).await
}

/// [`stop_signal`] for the signals `on` names; one it leaves out is never listened for here.
#[cfg(unix)]
async fn stop_signal_of(on: ExitOn) -> std::io::Result<(&'static str, i32)> {
    use tokio::signal::unix::{SignalKind, signal};
    let (int, term, hup) = (SignalKind::interrupt(), SignalKind::terminate(), SignalKind::hangup());
    let (mut on_term, mut on_hup) = (signal(term)?, signal(hup)?);
    let mut on_int = match on {
        ExitOn::EveryStop => Some(signal(int)?),
        ExitOn::TermAndHup => None,
    };
    let sigint = async {
        match on_int.as_mut() {
            Some(s) => s.recv().await,
            None => std::future::pending().await,
        }
    };
    Ok(tokio::select! {
        _ = sigint => ("SIGINT", int.as_raw_value()),
        _ = on_term.recv() => ("SIGTERM", term.as_raw_value()),
        _ = on_hup.recv() => ("SIGHUP", hup.as_raw_value()),
    })
}

/// Ctrl-c only, where there are no Unix signals; with [`ExitOn::TermAndHup`], nothing.
#[cfg(not(unix))]
async fn stop_signal_of(on: ExitOn) -> std::io::Result<(&'static str, i32)> {
    if on == ExitOn::TermAndHup {
        return std::future::pending().await;
    }
    tokio::signal::ctrl_c().await?;
    Ok(("ctrl-c", 2))
}

/// Silence the synth for a signal and exit: every engine in the process sends its PANIC and its
/// worker releases what it holds and ends (`Engine::stop_all`), then the process exits with 128
/// plus the signal's number. The log line counts what was found and what ended; a worker that
/// did not end in time is a warning, since its notes may still sound.
fn exit_for_signal(name: &str, number: i32) -> ! {
    let (running, ended) = Engine::stop_all(WORKER_STOP_WAIT);
    if running == 0 {
        tracing::info!("{name}: no MIDI worker is running; exiting");
    } else if ended < running {
        tracing::warn!("{name}: {ended} of {running} MIDI workers released the synth and ended within {} ms; notes may still sound; exiting", WORKER_STOP_WAIT.as_millis());
    } else {
        tracing::info!("{name}: {ended} of {running} MIDI workers released the synth and ended; exiting");
    }
    std::process::exit(128 + number)
}

/// Wait for a signal on a thread of its own and exit for it, for the window, whose main thread is
/// busy with its event loop. A recording is left as a kill leaves it. A failure to listen is logged; a
/// signal then ends the process with its notes held, as it did before.
fn exit_on_signals() {
    exit_on(ExitOn::EveryStop);
}

/// How long the spike's SIGINT fallback waits, after a SIGINT, for the spike's own listener
/// (`spike::CtrlC`) to count it. That listener counts on a thread of its own as soon as tokio wakes
/// it; this is a margin for a loaded machine, not a measured time. It delays the stop only when the
/// spike's listener is missing.
const SPIKE_SIGINT_GRACE: Duration = Duration::from_secs(1);

/// The signal drill only: run it as if `spike::CtrlC::install` had failed, with no SIGINT listener
/// of the spike's own, so the process test sees [`spike_sigint_fallback`] act. Install's own ways
/// to fail (no thread, no runtime, no signal registration, no listener within its wait) cannot be
/// caused from outside the process; the drill runs only with `--no-midi`.
const DRILL_NO_LISTENER_VAR: &str = "PS3300_SIGNAL_DRILL_NO_SPIKE_LISTENER";

/// The spike's fallback for SIGINT. A running spike owns SIGINT (`spike::CtrlC`), so [`exit_on`]
/// leaves SIGINT out for it; but `CtrlC::install` only logs when it cannot listen, and a SIGINT
/// then ended the spike by the default action, with no `Engine::stop_all`, so the synth's notes
/// stayed held. This listens too (tokio hands every SIGINT to every listener) and, after each
/// SIGINT, waits [`SPIKE_SIGINT_GRACE`]: when `counted` (the spike's listener's count,
/// `CtrlC::received`) is still 0, that listener is not there, and the process exits as every mode
/// does on SIGINT ([`exit_for_signal`], which runs `Engine::stop_all`). Once the spike's listener
/// has counted a SIGINT this does nothing, so the spike's restore runs to its end. It returns once
/// its listener is in place, waiting at most [`SPIKE_FALLBACK_LISTEN_WAIT`]; a failure to listen is
/// logged.
fn spike_sigint_fallback(counted: impl Fn() -> usize + Send + 'static) {
    const NO_FALLBACK: &str = "no SIGINT fallback for the spike: if its own listener is missing too, Ctrl-C ends it with the synth's notes held";
    let (ready, listening) = mpsc::channel::<String>();
    let spawned = std::thread::Builder::new().name("ps3300-spike-sigint-fallback".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                let _ = ready.send(format!("{NO_FALLBACK} (no runtime: {e})"));
                return;
            }
        };
        match rt.block_on(sigint_unheard(counted, SPIKE_SIGINT_GRACE, || drop(ready.send(String::new())))) {
            Ok(()) => {
                tracing::warn!(
                    "SIGINT: the spike's own listener did not count it within {} ms, so the spike cannot stop at its pause and put \
                     the edit buffer back; stopping every MIDI worker instead",
                    SPIKE_SIGINT_GRACE.as_millis()
                );
                exit_for_signal("SIGINT", 2)
            }
            Err(e) => drop(ready.send(format!("{NO_FALLBACK} ({e})"))),
        }
    });
    let failed = match spawned {
        Err(e) => Some(format!("{NO_FALLBACK} ({e})")),
        Ok(_) => match listening.recv_timeout(SPIKE_FALLBACK_LISTEN_WAIT) {
            Ok(why) => Some(why).filter(|w| !w.is_empty()),
            Err(_) => Some(format!("{NO_FALLBACK} (no listener within {SPIKE_FALLBACK_LISTEN_WAIT:?})")),
        },
    };
    if let Some(why) = failed {
        tracing::warn!("{why}");
    }
}

/// How long [`spike_sigint_fallback`] waits for its listener to be in place, as `spike::CtrlC`
/// waits for its own.
const SPIKE_FALLBACK_LISTEN_WAIT: Duration = Duration::from_secs(2);

/// Returns once a SIGINT has gone `grace` with `counted` still at 0; an error when SIGINT cannot be
/// listened for. `listening` runs once the listener is in place.
async fn sigint_unheard(counted: impl Fn() -> usize, grace: Duration, listening: impl FnOnce()) -> std::io::Result<()> {
    #[cfg(unix)]
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    listening();
    loop {
        #[cfg(unix)]
        let got = sigint.recv().await.is_some();
        #[cfg(not(unix))]
        let got = tokio::signal::ctrl_c().await.is_ok();
        if !got {
            return std::future::pending().await;
        }
        tokio::time::sleep(grace).await;
        if counted() == 0 {
            return Ok(());
        }
    }
}

/// [`exit_on_signals`] for the signals `on` names.
fn exit_on(on: ExitOn) {
    const NO_HANDLERS: &str = "no signal handlers: a kill or a closed terminal leaves the synth's notes held";
    let spawned = std::thread::Builder::new().name("ps3300-signals".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                tracing::warn!("{NO_HANDLERS} ({e})");
                return;
            }
        };
        match rt.block_on(stop_signal_of(on)) {
            Ok((name, number)) => exit_for_signal(name, number),
            Err(e) => tracing::warn!("{NO_HANDLERS} ({e})"),
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("{NO_HANDLERS} ({e})");
    }
}

fn engine_config(cli: &Cli) -> EngineConfig {
    let defaults = EngineConfig::default();
    let pot_law = &defaults.pot_law;
    match pot_law.error() {
        Some(e) => tracing::error!("TEMPERAMENT pot law table not read, the curve plans: {e}"),
        None => tracing::info!(table = pot_law.table(), from = %ps3300_core::pot_law::InUse::startup_path().display(), "TEMPERAMENT pot law"),
    }
    let s = cli.running();
    EngineConfig {
        midi_enabled: !cli.no_midi,
        port_override: s.midi_port,
        // The mode is what to assume until the probe reads it from the synth at the connect.
        layout: WireLayout { global_channel: s.global_channel.clamp(1, 16) - 1, multi_channel: s.midi_mode.assumes_multi_channel() },
        // A connect (the window opening, a stdio session, a replug) keeps the sound on the synth,
        // dialled by hand or left by the process that had the synth before, as the live patch.
        adopt_edit_buffer: true,
        ..defaults
    }
}

/// What the window and `--headless` open besides the synth input: the call output when the settings
/// turn it on, and the microphone they name. --no-audio-hub opens no input of its own accord: a
/// saved microphone waits, and only one named by --mic-input opens, as before there were settings.
fn at_launch(cli: &Cli) -> AtLaunch {
    AtLaunch { mic: !cli.no_audio_hub || cli.mic_input.is_some(), call_output: true }
}

/// The input a spike or a hub soak records, as (device name hint, 0-based channel): the flags, else
/// the saved synth input. With no name it is the microAUDIO, and no other device.
fn recorded_input(cli: &Cli) -> (Option<String>, u16) {
    let saved = cli.saved.synth_input.clone().unwrap_or_default();
    (cli.audio_input.clone().or(saved.device), cli.audio_channel.unwrap_or(saved.channel).max(1) - 1)
}

/// `--hub-soak`: watch the synth input for `minutes` and report its counters.
fn run_hub_soak(cli: &Cli, minutes: u32) -> anyhow::Result<()> {
    let (name, channel) = recorded_input(cli);
    let input = HubInput::open(name.as_deref(), channel).map_err(|e| anyhow::anyhow!(e))?;
    tracing::info!("hub soak: {} input {} at {} Hz for {minutes} min", input.device, channel + 1, input.sample_rate);
    let report = hub::soak(&input, Duration::from_secs(60 * u64::from(minutes)), Duration::from_secs(60), |t, s| {
        tracing::info!(
            "hub soak minute {}: {} callbacks, {} dropped callbacks ({} frames), {} stream errors, {} overruns",
            t.as_secs() / 60,
            s.callbacks,
            s.dropped_callbacks,
            s.dropped_frames,
            s.stream_errors,
            s.overruns
        );
    });
    input.close();
    let json = serde_json::to_string(&report)?;
    if report.clean {
        tracing::info!("hub soak clean: {json}");
        Ok(())
    } else {
        anyhow::bail!("hub soak not clean: {json}")
    }
}

/// The client closing stdin ends the session, and the bridge's headless engine with it
/// (`Engine::shutdown` waits for its release). The runtime is then given [`STDIO_STOP_WAIT`] to
/// stop its tasks: a blocking read stdin left behind would otherwise hold the process open.
///
/// The first signal ends the session too, after a PANIC, so a recording there is closed and its
/// manifest written; the process then exits with 128 plus the signal's number. A second one ends it
/// at once ([`exit_for_signal`]), which leaves a recording as a kill does. One set of listeners
/// serves both, as for `ps3300 call`.
fn run_stdio(cli: &Cli, home: &Arc<SettingsHome>) -> anyhow::Result<()> {
    StartupSweep::UserData.run();
    let rt = tokio::runtime::Runtime::new().context("tokio runtime")?;
    let opts = stdio_options(cli, home);
    let session = async {
        let mut signals = cli_call::Signals::listen();
        let (tell, told) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (name, number) = signals.next().await;
            tracing::info!("{name}: PANIC, then ending the stdio session");
            let _ = tell.send((name, number));
            let (name, number) = signals.next().await;
            exit_for_signal(name, number)
        });
        let first = async {
            match told.await {
                Ok(signal) => signal,
                Err(_) => std::future::pending().await,
            }
        };
        let ended = stdio::run(opts, first).await?;
        if let Some((name, number)) = ended {
            exit_for_signal(name, number);
        }
        anyhow::Ok(())
    };
    run_then_stop(rt, session, STDIO_STOP_WAIT)
}

/// What `--mcp-stdio`'s bridge runs with: the GUI's port, the engine it starts when no GUI
/// answers, the `home` that opens that engine's synth input (none with `--no-midi`, where nothing
/// plays the synth), the tools it lists (`cli.profile`), and the preset library of `home`, so a
/// new Presets folder reaches its tools too.
fn stdio_options(cli: &Cli, home: &Arc<SettingsHome>) -> stdio::StdioOptions {
    let library = home.library();
    let mut opts = stdio::StdioOptions::new(cli.mcp_port(), library.dir.to_path_buf(), engine_config(cli));
    opts.data_dir = home.data_dir().map(Path::to_owned);
    opts.library = Some(library);
    opts.inputs = (!cli.no_midi).then(|| home.clone());
    opts.profile = cli.profile;
    opts
}

/// How long `--mcp-stdio` waits for its runtime's tasks once the session has ended.
const STDIO_STOP_WAIT: Duration = Duration::from_secs(2);

/// Run `session` on `rt`, then shut the runtime down, waiting at most `wait` for tasks still
/// running (tokio's stdin reads on a blocking thread that only a new line or EOF ends).
fn run_then_stop<T>(rt: tokio::runtime::Runtime, session: impl std::future::Future<Output = T>, wait: Duration) -> T {
    let out = rt.block_on(session);
    let asked = std::time::Instant::now();
    rt.shutdown_timeout(wait);
    if asked.elapsed() >= wait {
        tracing::warn!("the runtime's tasks did not all stop within {} ms of the session's end; exiting without them", wait.as_millis());
    }
    out
}

/// The startup sweep of old takes, search logs and slot backups (`retention::sweep_at_startup`),
/// which every mode runs before it serves. Outside the tests the user's data folder is the only
/// kind, so a mode cannot be started with a sweep that does nothing: `run_gui` handing
/// `GuiStart::serve` a `Counted` fails to compile.
#[derive(Clone, Copy)]
enum StartupSweep {
    /// The user's data folder (`ps3300_core::paths::app_data_dir`).
    UserData,
    /// A test's own stand-in, so the user's data folder is never read.
    #[cfg(test)]
    Counted(fn()),
}

impl StartupSweep {
    fn run(self) {
        match self {
            Self::UserData => ps3300_mcp::retention::sweep_at_startup(),
            #[cfg(test)]
            Self::Counted(f) => f(),
        }
    }
}

/// What `--headless` starts before it serves: the startup sweep (`run_headless` passes
/// `StartupSweep::UserData`, as `--mcp-stdio` and the window run it), the engine with the settings
/// `home` attached, the audio hub's inputs and the MCP server on the engine and `home`'s library.
fn start_headless(cli: &Cli, sweep: StartupSweep, home: Arc<SettingsHome>) -> (Arc<Engine>, Ps3300McpServer) {
    sweep.run();
    let engine = Engine::start(engine_config(cli));
    let library = home.library();
    settings_tools::attach(&engine, home.clone());
    home.start_inputs(at_launch(cli));
    let server = Ps3300McpServer::new(home.data_dir(), engine.clone(), library).with_profile(cli.profile);
    (engine, server)
}

fn run_headless(cli: &Cli, home: Arc<SettingsHome>) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new().context("tokio runtime")?;
    let (engine, server) = start_headless(cli, StartupSweep::UserData, home);
    let recorder = server.clone();
    let port = cli.mcp_port();
    let result = rt.block_on(async {
        let listener = http::bind(port).await.with_context(|| format!("bind 127.0.0.1:{port}"))?;
        tracing::info!("headless MCP server on http://127.0.0.1:{port}/mcp");
        let ct = CancellationToken::new();
        let serve = tokio::spawn(http::serve(server, listener, ct.clone()));
        let (name, _) = stop_signal().await.context("signal handlers")?;
        // The synth goes quiet first; the HTTP server's open sessions may take a while to close.
        tracing::info!("{name}: PANIC, then shutting down");
        engine.stop_and_panic();
        ct.cancel();
        if tokio::time::timeout(HEADLESS_STOP_WAIT, serve).await.is_err() {
            tracing::warn!("the HTTP server did not stop within {} s; shutting down without it", HEADLESS_STOP_WAIT.as_secs());
        }
        anyhow::Ok(())
    });
    engine.stop_and_panic();
    rt.block_on(recorder.close_recorder(HEADLESS_STOP_WAIT));
    engine.shutdown();
    rt.shutdown_timeout(HEADLESS_STOP_WAIT);
    result
}

/// How long the window waits for its HTTP server to bind before it opens without it.
const HTTP_BIND_WAIT: Duration = Duration::from_secs(3);

/// Start the HTTP server on its own runtime thread, serving `server` (the window's Stage switch
/// holds a session of the same one, so both see one jobs list). `Err` says why it is not
/// serving: when the port is taken, whether another PS-3300 workstation answers there (it then
/// owns the synth and agents reach it, not this window) or the bind's own error.
fn spawn_http(server: Ps3300McpServer, port: u16, ct: CancellationToken) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("ps3300-http".into()).spawn(move || {
        let rt = match tokio::runtime::Runtime::new() {
            Ok(rt) => rt,
            Err(e) => {
                tracing::error!("tokio runtime: {e}");
                let _ = tx.send(Err(format!("the HTTP server's runtime did not start ({e})")));
                return;
            }
        };
        rt.block_on(async move {
            match http::bind(port).await {
                Ok(listener) => {
                    let _ = tx.send(Ok(()));
                    tracing::info!("MCP server on http://127.0.0.1:{port}/mcp");
                    if let Err(e) = http::serve(server, listener, ct).await {
                        tracing::error!("MCP server stopped: {e}");
                    }
                }
                Err(e) => {
                    let why = if stdio::probe(port).await {
                        format!("port {port} is served by another PS-3300 workstation, which assistants reach instead of this window")
                    } else {
                        format!("port {port} could not be opened ({e})")
                    };
                    tracing::warn!("{why}; the GUI runs without the MCP HTTP server");
                    let _ = tx.send(Err(why));
                }
            }
        });
    });
    if let Err(e) = spawned {
        tracing::warn!("the HTTP server's thread did not start ({e}); the GUI runs without the MCP HTTP server");
        return Err(format!("the HTTP server's thread did not start ({e})"));
    }
    rx.recv_timeout(HTTP_BIND_WAIT)
        .unwrap_or_else(|_| Err(format!("the MCP server on port {port} did not start within {} s", HTTP_BIND_WAIT.as_secs())))
}

/// The window's own name.
const WINDOW_TITLE: &str = ps3300_mcp::APP_NAME;

/// The name `eframe` keys its saved state by. It is never shown, and a new one would lose the
/// window's place and size for everyone who has the app, so it does not follow [`WINDOW_TITLE`].
const SAVED_STATE_NAME: &str = "Korg PS-3300 FS Workstation";

/// The window's title, naming what keeps this window from the synth or from agents: the MIDI lock
/// another process holds ([`Engine::midi_refusal`]) and why the MCP port is not served. The
/// toolbar's connection light reads like an unplugged synth when MIDI was refused, so the title
/// is where the window says so; [`TitleKeeper`] keeps it current.
fn window_title(midi: Option<&Refused>, http: Option<&str>) -> String {
    let mut why = Vec::new();
    match midi {
        Some(Refused::Held { holder: Some(h), .. }) => why.push(format!("offline: the synth is held by {h}")),
        Some(Refused::Held { holder: None, .. }) => why.push("offline: another process holds the synth".to_string()),
        Some(Refused::Failed { error, .. }) => why.push(format!("offline: the MIDI lock could not be taken ({error})")),
        None => {}
    }
    if let Some(e) = http {
        why.push(format!("MCP off: {e}"));
    }
    if why.is_empty() { WINDOW_TITLE.to_string() } else { format!("{WINDOW_TITLE} ({})", why.join("; ")) }
}

/// Keeps the window's title on [`window_title`] as what it names changes: a refused engine takes
/// the synth when the holder lets go, and the holder can change while it waits. An egui plugin, so
/// it runs at the start of every pass the window makes, and the engine wakes the window when its
/// refusal changes or clears. It sends the title only when it changes, and always to the window's
/// own viewport.
struct TitleKeeper {
    /// Weak, so the window's context (which holds this) and the engine (whose repaint callback holds
    /// the context) do not keep each other alive.
    engine: Weak<Engine>,
    /// Why MCP is not served, if it is not: fixed for the window's life, as the port is bound once.
    http: Option<String>,
    /// The title the window has now.
    shown: String,
}

impl TitleKeeper {
    fn new(engine: &Arc<Engine>, http: Option<String>) -> Self {
        let shown = window_title(engine.midi_refusal().as_ref(), http.as_deref());
        Self { engine: Arc::downgrade(engine), http, shown }
    }
}

impl egui::Plugin for TitleKeeper {
    fn debug_name(&self) -> &'static str {
        "ps3300-window-title"
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let Some(engine) = self.engine.upgrade() else { return };
        let title = window_title(engine.midi_refusal().as_ref(), self.http.as_deref());
        if title != self.shown {
            ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Title(title.clone()));
            self.shown = title;
        }
    }
}

/// The window's start, up to opening it: the MCP server on its port, or why not, and the title.
/// `run_gui` opens the window on it, and the startup tests drive the same start with an engine of
/// their own.
struct GuiStart {
    engine: Arc<Engine>,
    stage_server: Ps3300McpServer,
    library: PresetLibrary,
    port: u16,
    http_ok: bool,
    title: TitleKeeper,
    settings: settings_ui::SettingsWindow,
}

impl GuiStart {
    /// Serve MCP from `engine` on the port `cli` gives, with `cli.profile`'s tools, until `ct` is
    /// cancelled (the window's Stage switch holds a session of the same server, so both see one
    /// jobs list), and work out the title from the engine's MIDI refusal and the server's start.
    /// `sweep` runs first: `run_gui` passes `StartupSweep::UserData`, as `--mcp-stdio` and
    /// `--headless` run it, and a test its own. The port and the profile are read here from `cli`,
    /// as `start_headless` and `stdio_options` read theirs, so no caller passes one of its own.
    /// The settings `home` is attached to the engine, so the window and the server change one
    /// file; the window's Settings open at once when there was no file at launch.
    fn serve(engine: Arc<Engine>, cli: &Cli, ct: CancellationToken, sweep: StartupSweep, home: Arc<SettingsHome>) -> Self {
        sweep.run();
        let port = cli.mcp_port();
        settings_tools::attach(&engine, home.clone());
        // The window plays the scenes, so only a run with one has a desk for them.
        let desk = SceneDesk::load(Some(home.path().with_file_name(ps3300_core::scene::FILE_NAME)));
        // Also while another process has the synth: its controllers are not the synth's.
        let desk = if engine.status().midi_enabled || engine.midi_refusal().is_some() { desk.listening(&engine) } else { desk };
        scene_tools::attach(&engine, Arc::new(desk));
        // One library for the server, the window and the settings, so a new Presets folder
        // reaches all three.
        let library = home.library();
        let server = Ps3300McpServer::new(home.data_dir(), engine.clone(), library.clone()).with_profile(cli.profile);
        // What the person starts or changes from the window's pages is theirs, not an assistant's.
        let stage_server = server.window_session();
        let http = spawn_http(server, port, ct);
        let title = TitleKeeper::new(&engine, http.as_ref().err().cloned());
        let settings = settings_ui::SettingsWindow::at_launch(home.clone(), engine.clone());
        Self { engine, stage_server, library, port, http_ok: http.is_ok(), title, settings }
    }

    /// The window's options: its title as it opens, and its sizes.
    fn options(&self) -> eframe::NativeOptions {
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_title(self.title.shown.clone())
                .with_inner_size(app::DEFAULT_WINDOW)
                .with_min_inner_size(app::MIN_WINDOW),
            ..Default::default()
        }
    }

    /// The window's app, with the title kept current from its first pass, the Settings window
    /// drawn over it and the window's colour kept for all of it.
    fn into_app(self, cc: &eframe::CreationContext<'_>) -> colour::InColour<settings_ui::WithSettings<app::Ps3300App>> {
        cc.egui_ctx.add_plugin(self.title);
        let own = self.stage_server.window_session();
        let app = app::Ps3300App::new(self.stage_server.data_dir(), cc, self.engine, self.library, self.port, self.http_ok).with_stage_server(self.stage_server).with_changes(own);
        #[cfg(target_os = "macos")]
        let app = {
            let mut app = app;
            if objc2::MainThreadMarker::new().is_some() {
                app.install_menu(&cc.egui_ctx);
            }
            app
        };
        colour::InColour::new(cc, settings_ui::WithSettings::new(app, self.settings))
    }
}

/// winit can exit inside the event loop on Quit, so on_exit also stops this engine.
/// On unwind or an ordinary return the guard cancels the server and covers any missed stop.
fn stop_window_engine(engine: &Engine) {
    if engine.worker_status().alive {
        engine.stop_and_panic();
        if !engine.shutdown() {
            tracing::error!("window closed before the MIDI worker confirmed shutdown");
        }
    }
}

fn with_window_engine<T>(engine: &Engine, ct: CancellationToken, run: impl FnOnce(CancellationToken) -> T) -> T {
    struct WindowStop<'a> {
        engine: &'a Engine,
        ct: CancellationToken,
    }
    impl Drop for WindowStop<'_> {
        fn drop(&mut self) {
            self.ct.cancel();
            stop_window_engine(self.engine);
        }
    }
    let stop = WindowStop { engine, ct };
    run(stop.ct.clone())
}

fn run_gui(cli: &Cli, home: Arc<SettingsHome>) -> anyhow::Result<()> {
    let engine = Engine::start(engine_config(cli));
    with_window_engine(&engine, CancellationToken::new(), |ct| {
        exit_on_signals();
        home.start_inputs(at_launch(cli));
        let start = GuiStart::serve(engine.clone(), cli, ct, StartupSweep::UserData, home);
        colour::open(SAVED_STATE_NAME, start, GuiStart::options, GuiStart::into_app)
            .map_err(|e| anyhow::anyhow!("window: {e}"))
    })
}

/// SIGINT is the spike's own: it stops at its next pause, puts the edit buffer back and reads it
/// back, and only then does the process exit, with 130 as for any SIGINT. SIGTERM and SIGHUP end
/// it as they end every mode (PANIC, no restore). A SIGINT the spike's own listener does not count
/// (it could not be installed) ends it as SIGINT ends every mode ([`spike_sigint_fallback`]).
fn run_spike(cli: &Cli, name: spike::SpikeName) -> anyhow::Result<()> {
    let ctrl_c = if name == spike::SpikeName::SignalDrill && std::env::var_os(DRILL_NO_LISTENER_VAR).is_some() {
        tracing::warn!("signal drill: no SIGINT listener of the spike's own ({DRILL_NO_LISTENER_VAR}), as when it cannot be installed");
        None
    } else {
        Some(Arc::new(spike::CtrlC::install()))
    };
    exit_on(ExitOn::TermAndHup);
    let counted = ctrl_c.clone();
    spike_sigint_fallback(move || counted.as_ref().map_or(0, |c| c.received()));
    let abort = ctrl_c.as_ref().map_or_else(|| Arc::new(std::sync::atomic::AtomicBool::new(false)), |c| c.abort());
    let result = run_spike_with(
        spike::SpikeOptions {
            name,
            out_dir: cli.out.clone().unwrap_or_else(spike::default_out_dir),
            port: cli.mcp_port(),
            engine: engine_config(cli),
            audio_input: recorded_input(cli).0,
            audio_channel: recorded_input(cli).1,
            max_minutes: cli.max_minutes,
            only: cli.only.clone(),
        },
        abort,
    );
    if ctrl_c.as_ref().is_none_or(|c| c.received() == 0) {
        return result;
    }
    if let Err(e) = &result {
        tracing::error!("{e:#}");
    }
    tracing::info!("SIGINT: the spike has ended and its restore is done or logged as failed; exiting");
    // 128 plus SIGINT's number, as a shell reports a process SIGINT ended.
    std::process::exit(128 + 2)
}

/// Run a spike, unless another process holds the MIDI lock: a spike drives the synth, and its
/// engine would stay offline while the spike waited for a port that never opens.
/// Refused at once, naming the holder.
///
/// The check lets go before the spike's engine takes the lock, so a process can take it in that
/// gap. The engine's own take is then refused and its warning names the holder, and the spike
/// fails waiting for the port; nothing drives the synth twice. The startup tests drive a holder
/// into that gap. `abort` is the spike's own SIGINT flag (`spike::CtrlC`).
fn run_spike_with(opts: spike::SpikeOptions, abort: Arc<std::sync::atomic::AtomicBool>) -> anyhow::Result<()> {
    if opts.engine.midi_enabled
        && let Err(refused) = authority::check(&opts.engine.midi_lock)
    {
        tracing::warn!("spike not started: {refused}");
        anyhow::bail!("a spike drives the synth, and {refused}. Stop that process, then run the spike");
    }
    spike::run(opts, abort)
}

/// Refuses root in every mode. Nothing here needs it, any program on this Mac may call the server
/// without a password, and settings and takes written by root would be locked to their owner.
/// `user` is the effective user, so `sudo` and a setuid copy are both refused.
fn refuse_root(user: rustix::process::Uid) -> anyhow::Result<()> {
    if user.is_root() {
        anyhow::bail!("ps3300 does not run as root and nothing was started. Run it again as yourself, without sudo");
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let mut cli = Cli::parse();
    refuse_root(rustix::process::geteuid())?;
    // A subcommand sets up its own quieter logging first, then reads the same settings home.
    if let Some(command) = cli.command.take() {
        cli_call::run(cli, command)
    }
    init_tracing(&cli);
    let home = settings_home(&mut cli);
    if let Some(name) = cli.spike {
        return run_spike(&cli, name);
    }
    if let Some(minutes) = cli.hub_soak {
        return run_hub_soak(&cli, minutes);
    }
    cli.profile = resolve_profile(&cli).map_err(anyhow::Error::msg)?;
    tracing::debug!("presets: {}", home.library().dir.display());
    if cli.mcp_stdio {
        run_stdio(&cli, &home)
    } else if cli.headless {
        run_headless(&cli, home)
    } else {
        run_gui(&cli, home)
    }
}

#[cfg(test)]
mod cli_tests {
    use super::startup_tests::{temp_dir, test_home};
    use super::*;
    use ps3300_core::settings::AudioInput;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("ps3300").chain(args.iter().copied()))
    }

    #[test]
    fn offline_editing_never_starts_a_substitute_instrument() {
        for args in [vec!["--demo"], vec!["--headless", "--demo"], vec!["--no-midi", "--demo"]] {
            assert_eq!(parse(&args).err().unwrap().kind(), clap::error::ErrorKind::UnknownArgument);
        }
        let config = engine_config(&parse(&["--no-midi"]).unwrap());
        assert!(!config.midi_enabled && config.fake_synth.is_none());
    }

    /// With neither flag a spike records the saved input on its saved channel, and --help says so. Seen
    /// failing with the microAUDIO and channel 1 given as the defaults.
    #[test]
    fn the_help_says_the_saved_input_is_the_default() {
        let mut cli = parse(&[]).unwrap();
        cli.saved.synth_input = Some(AudioInput { device: Some("Scarlett".into()), channel: 2 });
        assert_eq!(recorded_input(&cli), (Some("Scarlett".into()), 1));
        let command = <Cli as clap::CommandFactory>::command();
        for (flag, default) in [
            ("audio_input", "Default: the saved Synth audio input, else the microAUDIO."),
            ("audio_channel", "Default: the saved channel, else 1"),
            ("mic_channel", "Default: the saved channel, else 1"),
        ] {
            let arg = command.get_arguments().find(|a| a.get_id() == flag).unwrap();
            let help = arg.get_long_help().or(arg.get_help()).unwrap().to_string();
            assert!(help.contains(default), "{flag}: {help}");
        }
    }

    /// --help opens with the program's own name and what it is. Seen failing with the line as it was,
    /// which opened with the synth's name.
    #[test]
    fn the_help_opens_with_the_program_s_name() {
        let mut command = <Cli as clap::CommandFactory>::command();
        for help in [command.render_help(), command.render_long_help()].map(|h| h.to_string()) {
            let first = help.lines().next().unwrap_or_default();
            assert_eq!(first, format!("{}: a desktop app and MCP server for the Korg PS-3300 FS", ps3300_mcp::APP_NAME));
        }
    }

    #[test]
    fn window_logging_ignores_inherited_shell_noise_filters() {
        let from_shell = |k: &str| (k == "RUST_LOG").then(|| "warn".to_string());
        let window = parse(&[]).unwrap();
        assert_eq!(log_filter(&window, from_shell).to_string(), "info");
        assert_eq!(log_filter(&window, |k| (k == "PS3300_LOG").then(|| "debug".into())).to_string(), "debug");
        for arg in ["--headless", "--mcp-stdio"] {
            assert_eq!(log_filter(&parse(&[arg]).unwrap(), from_shell).to_string(), "warn");
        }
    }

    /// Root is refused and an ordinary user is not, and `main` asks before it does anything else:
    /// a subcommand, a log line and the settings folder all come after. Seen failing with the
    /// `is_root` test turned off, and with the call moved under the subcommand.
    #[test]
    fn root_is_refused_before_anything_starts() {
        use rustix::process::Uid;
        let refused = refuse_root(Uid::ROOT).unwrap_err().to_string();
        assert!(refused.contains("does not run as root") && refused.contains("without sudo"), "{refused}");
        refuse_root(Uid::from_raw(501)).unwrap();

        let source = include_str!("main.rs");
        let body = &source[source.find("\nfn main()").unwrap()..];
        let at = |what: &str| body.find(what).unwrap_or_else(|| panic!("main no longer has {what}"));
        let check = at("refuse_root(rustix::process::geteuid())?");
        for later in ["cli_call::run(", "init_tracing(&cli)", "settings_home("] {
            assert!(check < at(later), "{later} runs before root is refused");
        }
    }

    /// `--tools` is read as given for every serving mode, and the profile it names is set only
    /// by `main` through `ToolProfile::resolve`, so a parse alone leaves every tool listed.
    #[test]
    fn the_tools_flag_parses_for_each_serving_mode() {
        for mode in [&["--mcp-stdio"][..], &["--headless"], &[]] {
            let args: Vec<&str> = mode.iter().copied().chain(["--tools", "core"]).collect();
            let cli = parse(&args).unwrap();
            assert_eq!((cli.tools.as_deref(), cli.profile), (Some("core"), ToolProfile::All), "{args:?}");
        }
        assert_eq!(parse(&["--mcp-stdio"]).unwrap().tools, None);
    }

    #[test]
    fn spike_arguments_parse() {
        let cli = parse(&["--spike", "program-roundtrip"]).unwrap();
        assert_eq!(cli.spike, Some(spike::SpikeName::ProgramRoundtrip));
        assert_eq!((cli.out, cli.audio_channel), (None, None));
        let cli = parse(&["--spike", "nrpn-lsb", "--out", "/tmp/x", "--audio-input", "micro", "--audio-channel", "2"]).unwrap();
        assert_eq!(cli.spike, Some(spike::SpikeName::NrpnLsb));
        assert_eq!(cli.out.as_deref(), Some(Path::new("/tmp/x")));
        assert_eq!((cli.audio_input.as_deref(), cli.audio_channel), (Some("micro"), Some(2)));
        for name in ["current-dump-stream", "latency"] {
            assert!(parse(&["--spike", name]).is_ok(), "{name}");
        }
    }

    /// The archaeology names parse to their sections, and the time limit goes with a spike
    /// only. Seen failing with `archaeology-ccs` mapped to the bytes section ("[Bytes]" against
    /// "[Ccs]").
    #[test]
    fn archaeology_arguments_parse() {
        use spike::SpikeName as N;
        for (name, want) in [
            ("archaeology", N::Archaeology),
            ("archaeology-bytes", N::ArchaeologyBytes),
            ("archaeology-ccs", N::ArchaeologyCcs),
            ("archaeology-messages", N::ArchaeologyMessages),
            ("archaeology-limits", N::ArchaeologyLimits),
        ] {
            let cli = parse(&["--spike", name, "--out", "/tmp/a", "--max-minutes", "30"]).unwrap();
            assert_eq!((cli.spike, cli.max_minutes), (Some(want), Some(30)), "{name}");
            assert_eq!(want.label(), name);
        }
        assert_eq!(N::Archaeology.archaeology_sections().len(), 4);
        assert_eq!(format!("{:?}", N::ArchaeologyCcs.archaeology_sections()), "[Ccs]");
        assert!(N::Latency.archaeology_sections().is_empty());
        assert!(parse(&["--max-minutes", "30"]).is_err(), "--max-minutes only goes with --spike");
        assert!(parse(&["--spike", "archaeology", "--max-minutes", "0"]).is_err());
    }

    #[test]
    fn spike_arguments_refuse_nonsense() {
        assert!(parse(&["--spike", "program-write"]).is_err(), "no such spike");
        assert!(parse(&["--out", "x"]).is_err(), "--out only goes with --spike");
        assert!(parse(&["--spike", "latency", "--headless"]).is_err());
        assert!(parse(&["--spike", "latency", "--mcp-stdio"]).is_err());
        assert!(parse(&["--spike", "latency", "--audio-channel", "0"]).is_err(), "1-based");
        assert!(parse(&[]).unwrap().spike.is_none(), "the GUI stays the default");
    }

    /// The synth input and the microphone a launch with `cli` wishes for.
    pub(super) fn hub_plan(cli: &Cli) -> (Option<AudioInput>, Option<AudioInput>) {
        let s = cli.running();
        (s.synth_input, s.mic_input.filter(|_| at_launch(cli).mic))
    }

    pub(super) fn input(device: &str, channel: u16) -> Option<AudioInput> {
        Some(AudioInput { device: Some(device.into()), channel })
    }

    #[test]
    fn audio_hub_arguments() {
        let cli = parse(&[]).unwrap();
        assert_eq!(hub_plan(&cli), (Some(AudioInput { device: None, channel: 1 }), None), "the synth input opens at launch by default");
        let cli = parse(&["--audio-input", "micro", "--audio-channel", "2", "--mic-input", "MacBook", "--mic-channel", "3"]).unwrap();
        assert_eq!(hub_plan(&cli), (input("micro", 2), input("MacBook", 3)));
        let cli = parse(&["--headless", "--no-audio-hub"]).unwrap();
        assert_eq!(hub_plan(&cli), (None, None));
        assert!(parse(&["--mic-channel", "2"]).is_err(), "--mic-channel needs --mic-input");
        assert!(parse(&["--mic-input", "m", "--mic-channel", "0"]).is_err(), "1-based");

        assert_eq!(parse(&["--hub-soak", "60"]).unwrap().hub_soak, Some(60));
        assert_eq!(parse(&["--hub-soak", "5", "--audio-input", "micro"]).unwrap().audio_input.as_deref(), Some("micro"));
        assert!(parse(&["--hub-soak", "0"]).is_err());
        assert!(parse(&["--hub-soak", "60", "--headless"]).is_err());
        assert!(parse(&["--hub-soak", "60", "--mcp-stdio"]).is_err());
        assert!(parse(&["--hub-soak", "60", "--spike", "latency"]).is_err());
    }

    /// `--mcp-stdio` looks after a synth input for its own engine only when the synth is played,
    /// and with --no-audio-hub it wishes for none. Seen failing with the --no-midi check
    /// switched off.
    #[test]
    fn the_stdio_engine_opens_a_synth_input_only_with_midi_and_the_hub() {
        let dir = temp_dir("stdio-inputs");
        let inputs = |args: &[&str]| stdio_options(&parse(args).unwrap(), &test_home(&dir)).inputs;
        assert!(inputs(&["--mcp-stdio"]).is_some());
        assert!(inputs(&["--mcp-stdio", "--no-midi"]).is_none(), "no synth played, nothing to watch");
        assert_eq!(hub_plan(&parse(&["--mcp-stdio", "--no-audio-hub"]).unwrap()).0, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The session's end does not wait on a blocking task still running: the runtime is shut
    /// down within the wait. Seen failing with the runtime dropped instead (it waited the 3 s).
    #[test]
    fn the_stdio_runtime_stops_within_its_wait() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let started = std::time::Instant::now();
        let out = run_then_stop(
            rt,
            async {
                tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_secs(3)));
                7
            },
            Duration::from_millis(200),
        );
        assert_eq!(out, 7);
        assert!(started.elapsed() < Duration::from_millis(1500), "waited {:?}", started.elapsed());
    }

    /// Every mode's engine adopts the synth's edit buffer at a connect, so opening the
    /// window, a stdio session or a replug keeps a sound dialled by hand instead of sending the
    /// app's patch over it. Seen failing with `adopt_edit_buffer: false` in `engine_config`.
    #[test]
    fn every_mode_adopts_the_synths_edit_buffer_at_connect() {
        for args in [&[][..], &["--headless"], &["--mcp-stdio"], &["--spike", "latency"]] {
            assert!(engine_config(&parse(args).unwrap()).adopt_edit_buffer, "{args:?}");
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::cli_tests::{hub_plan, input};
    use super::*;
    use ps3300_audio::AudioHub;
    use ps3300_midi::authority::MidiLock;
    use std::io::Read as _;
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    /// Set only in a child this test binary starts: the path whose lock the child holds until its
    /// stdin closes ([`held_for_parent`]).
    const HOLD_ENV: &str = "PS3300_APP_TEST_HOLD_MIDI_LOCK";
    /// A port name no real port contains, so an engine with MIDI on opens none.
    const NO_PORT: &str = "ps3300-app-test-no-such-port";

    /// An offline server for the window's HTTP thread to serve, with no MIDI and so no lock.
    fn offline_server(tag: &str) -> (std::sync::Arc<Engine>, Ps3300McpServer) {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let dir = ps3300_core::test_dir::fresh(&format!("app-startup-{tag}"));
        (engine.clone(), Ps3300McpServer::new(None, engine, PresetLibrary::new(dir)))
    }

    /// A fresh folder of the calling test's own.
    pub(super) fn temp_dir(tag: &str) -> PathBuf {
        let dir = ps3300_core::test_dir::fresh(&format!("app-lock-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// What a test home acts on: an audio hub of its own, no device that opens or is listed, and
    /// the Presets folder `presets` whatever the setting says.
    fn test_reach(presets: PathBuf) -> settings_tools::Reach {
        settings_tools::Reach {
            hub: Arc::new(AudioHub::new()),
            open: Arc::new(|_: Option<&str>, _: u16| Err("no devices in tests".to_string())),
            list: Arc::new(Vec::new),
            presets: Arc::new(move |_: Option<&Path>| presets.clone()),
        }
    }

    /// A settings home on a file in `dir`, the test's own, with its library in `dir/presets`, so a
    /// test never reads the user's settings or opens an input.
    pub(super) fn test_home(dir: &Path) -> Arc<SettingsHome> {
        SettingsHome::load(dir.join(ps3300_core::settings::FILE_NAME), &Flags::default(), test_reach(dir.join("presets")))
    }

    #[test]
    fn call_starts_muted_without_a_marker_even_after_an_earlier_unmute() {
        let dir = temp_dir("fresh-call");
        let home = test_home(&dir);
        assert!(!home.path().with_extension("call-private").exists());
        for _ in 0..2 {
            initial_call_privacy(&home);
            assert!(home.hub().call_private());
            home.hub().set_call_private(false);
        }
    }

    /// A flag given wins over the saved setting for that run only, and the file is not written:
    /// with Global channel 7, a MIDI port, a microphone and port 4500 saved, `--global-channel 3
    /// --port 4600` runs on channel 3 and port 4600 with the saved port and microphone, and the
    /// file's bytes are the same after. Both flags pass the settings' own check, so a home that
    /// wrote what runs back to the file could. A run with no flags takes every saved value. Seen
    /// failing twice: with the flags left out of `Cli::running` (the engine was set for channel
    /// 7), and with the home saving what runs at load (the bytes changed).
    #[test]
    fn a_flag_wins_over_the_saved_setting_for_one_run_and_the_file_is_not_written() {
        let dir = temp_dir("settings-flags");
        let path = dir.join(ps3300_core::settings::FILE_NAME);
        let text = "{\n  \"global_channel\": 7,\n  \"midi_port\": \"Other Port\",\n  \"mcp_port\": 4500,\n  \"mic_input\": {\"device\": \"USB Mic\", \"channel\": 2}\n}\n";
        std::fs::write(&path, text).unwrap();
        let load = |cli: &Cli| SettingsHome::load(path.clone(), &cli.flags(), test_reach(dir.join("presets")));

        let mut cli = Cli::try_parse_from(["ps3300", "--no-midi", "--global-channel", "3", "--port", "4600"]).unwrap();
        let home = load(&cli);
        cli.saved = home.at_launch().clone();
        let config = engine_config(&cli);
        assert_eq!(config.layout.global_channel, 2, "the flag's channel 3, zero-based");
        assert_eq!(config.port_override.as_deref(), Some("Other Port"), "the saved port holds");
        assert_eq!(cli.mcp_port(), 4600);
        assert_eq!(hub_plan(&cli).1, input("USB Mic", 2), "the saved microphone opens");
        assert_eq!(home.flagged(), ["global_channel", "mcp_port"]);
        assert_eq!(home.running().global_channel, 3);
        assert!(home.running().check().is_ok(), "what runs could be saved, so an unwritten file means none was tried");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "the file is not written");

        let mut plain = Cli::try_parse_from(["ps3300", "--no-midi"]).unwrap();
        plain.saved = load(&plain).at_launch().clone();
        assert_eq!((engine_config(&plain).layout.global_channel, plain.mcp_port()), (6, 4500));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// --no-audio-hub opens no input of its own accord: a saved microphone waits for a launch
    /// without it, and one named by --mic-input still opens. Seen failing with the
    /// --no-audio-hub check taken out of `at_launch` (the saved microphone was planned).
    #[test]
    fn no_audio_hub_leaves_a_saved_microphone_closed() {
        let dir = temp_dir("settings-no-hub");
        let path = dir.join(ps3300_core::settings::FILE_NAME);
        std::fs::write(&path, "{\"mic_input\": {\"device\": \"USB Mic\", \"channel\": 2}}\n").unwrap();
        let plan = |args: &[&str]| {
            let mut cli = Cli::try_parse_from(std::iter::once("ps3300").chain(args.iter().copied())).unwrap();
            cli.saved = SettingsHome::load(path.clone(), &cli.flags(), test_reach(dir.join("presets"))).at_launch().clone();
            hub_plan(&cli)
        };
        assert_eq!(plan(&["--headless"]).1, input("USB Mic", 2), "without the flag the saved microphone opens");
        assert_eq!(plan(&["--headless", "--no-audio-hub"]), (None, None));
        // --mic-input with no --mic-channel keeps the saved channel.
        assert_eq!(plan(&["--headless", "--no-audio-hub", "--mic-input", "Other"]).1, input("Other", 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The window, a headless server and the stdio bridge's own engine read the one library the
    /// settings home holds, so a new Presets folder reaches each of them. Seen failing with
    /// `stdio_options` leaving `library` unset (the bridge opened a library of its own).
    #[test]
    fn every_mode_serves_the_settings_home_s_library() {
        let dir = temp_dir("settings-library");
        let home = test_home(&dir);
        let cli = Cli::try_parse_from(["ps3300", "--mcp-stdio", "--no-midi"]).unwrap();
        let opts = stdio_options(&cli, &home);
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        home.library().move_to(&moved);
        let bridge = opts.library.expect("the bridge's engine reads the home's library");
        assert_eq!(&*bridge.dir, moved.as_path());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An engine config with MIDI on that locks `lock`, a file of the test's own, never the real
    /// lock, and can open no port.
    fn midi_on(lock: &Path) -> EngineConfig {
        EngineConfig { midi_enabled: true, port_override: Some(NO_PORT.into()), midi_lock: lock.to_path_buf(), ..Default::default() }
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

    /// The child's part of a test that needs another process to hold the lock: in that child (the
    /// same test, run with [`HOLD_ENV`] set by [`Holder::start`]) it holds the lock on the path
    /// [`HOLD_ENV`] names until stdin closes, and says true; in the test's own process, false.
    fn held_for_parent() -> bool {
        let Some(path) = std::env::var_os(HOLD_ENV) else { return false };
        let lock = MidiLock::take(Path::new(&path)).expect("the child takes the lock");
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        drop(lock);
        true
    }

    /// Another process holding the MIDI lock on a path. Dropping it kills the process and waits for
    /// it, on a failed assertion as on a pass, so no child outlives its test.
    struct Holder(Child);

    impl Holder {
        /// Run `test`, the caller's own full name, in a child that holds the lock on `path`;
        /// returned once the file names it as the holder.
        fn start(test: &str, path: &Path) -> Self {
            let child = Command::new(std::env::current_exe().unwrap())
                .args([test, "--exact", "--nocapture", "--test-threads=1"])
                .env(HOLD_ENV, path)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let holder = Holder(child);
            let mine = format!("pid {} (", holder.pid());
            assert!(
                within(Duration::from_secs(20), || authority::holder(path).is_some_and(|h| h.starts_with(&mine))),
                "the child never took the lock on {}",
                path.display()
            );
            holder
        }

        fn pid(&self) -> u32 {
            self.0.id()
        }
    }

    impl Drop for Holder {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// Shuts its engine down when dropped, on a failed assertion as on a pass, so a worker with
    /// MIDI on does not outlive its test.
    struct Stops(Arc<Engine>);

    impl Drop for Stops {
        fn drop(&mut self) {
            self.0.shutdown();
        }
    }

    /// The titles the window was sent in the harness's last pass.
    fn titles_sent<A>(harness: &egui_kittest::Harness<'_, A>) -> Vec<String> {
        let Some(root) = harness.output().viewport_output.get(&egui::ViewportId::ROOT) else { return Vec::new() };
        root.commands
            .iter()
            .filter_map(|c| match c {
                egui::ViewportCommand::Title(t) => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    /// The title names what keeps the window from the synth and from agents, and stays the plain
    /// name when nothing does.
    #[test]
    fn the_title_says_who_holds_the_synth_and_why_mcp_is_off() {
        assert_eq!(window_title(None, None), "PS-3300 Workstation");
        assert_eq!(SAVED_STATE_NAME, "Korg PS-3300 FS Workstation", "the saved window state is found under it");
        let held = Refused::Held { path: "/x/midi.lock".into(), holder: Some("pid 7 (ps3300 --mcp-stdio)".into()) };
        assert_eq!(
            window_title(Some(&held), Some("port 3300 is served by another PS-3300 workstation, which assistants reach instead of this window")),
            "PS-3300 Workstation (offline: the synth is held by pid 7 (ps3300 --mcp-stdio); MCP off: port 3300 is served by \
             another PS-3300 workstation, which assistants reach instead of this window)"
        );
        let unnamed = Refused::Held { path: "/x/midi.lock".into(), holder: None };
        assert_eq!(window_title(Some(&unnamed), None), "PS-3300 Workstation (offline: another process holds the synth)");
        let failed = Refused::Failed { path: "/x/midi.lock".into(), error: "Permission denied (os error 13)".into() };
        assert_eq!(
            window_title(Some(&failed), None),
            "PS-3300 Workstation (offline: the MIDI lock could not be taken (Permission denied (os error 13)))"
        );
    }

    /// A port another program holds: the window serves nothing there and says which port and the
    /// bind's error. Uses a port of its own, never 3300.
    #[test]
    fn a_port_another_program_holds_is_named_with_the_error() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let (engine, server) = offline_server("other-program");
        let ct = CancellationToken::new();
        let why = spawn_http(server, port, ct.clone()).expect_err("a taken port is not served");
        ct.cancel();
        engine.shutdown();
        assert!(why.starts_with(&format!("port {port} could not be opened (")), "{why}");
    }

    /// A port another PS-3300 workstation serves: the window says that one answers agents. Uses a
    /// port of its own, never 3300.
    #[test]
    fn a_port_another_workstation_serves_is_named_as_such() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (other_engine, other) = offline_server("other-workstation");
        let other_ct = CancellationToken::new();
        let port = rt.block_on(async {
            let listener = http::bind(0).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(http::serve(other, listener, other_ct.clone()));
            port
        });
        let (engine, server) = offline_server("second-window");
        let ct = CancellationToken::new();
        let why = spawn_http(server, port, ct.clone());
        ct.cancel();
        other_ct.cancel();
        engine.shutdown();
        other_engine.shutdown();
        rt.shutdown_timeout(Duration::from_secs(2));
        let why = why.expect_err("a port another workstation serves is not served twice");
        assert_eq!(why, format!("port {port} is served by another PS-3300 workstation, which assistants reach instead of this window"));
    }

    /// `run_gui`'s start, driven with an engine of the test's own: the window opens titled with who
    /// holds the synth and why MCP is off, keeps that title while nothing changes, and once the
    /// holder lets go and the engine takes the synth, its next pass drops the refusal from the
    /// title. Another process holds a lock of the test's own; the port is one another program
    /// holds, never 3300.
    #[test]
    fn the_window_title_follows_the_midi_lock() {
        if held_for_parent() {
            return;
        }
        let dir = temp_dir("title");
        let lock = dir.join("midi.lock");
        let holder = Holder::start("startup_tests::the_window_title_follows_the_midi_lock", &lock);
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let engine = Engine::start(midi_on(&lock));
        let _stops = Stops(engine.clone());
        let ct = CancellationToken::new();
        let _cancel = ct.clone().drop_guard();
        let cli = Cli::try_parse_from(["ps3300", "--port", &port.to_string()]).unwrap();
        let start = GuiStart::serve(engine.clone(), &cli, ct, StartupSweep::Counted(|| {}), test_home(&dir));
        let opened = start.options().viewport.title.unwrap_or_default();
        let held_by = format!("PS-3300 Workstation (offline: the synth is held by pid {} (", holder.pid());
        let port_off = format!("MCP off: port {port} could not be opened (");
        assert!(opened.starts_with(&held_by) && opened.contains(&format!("; {port_off}")), "the window opens naming the holder and the port: {opened}");

        let mut harness = egui_kittest::Harness::builder().build_eframe(|cc| start.into_app(cc));
        harness.step();
        assert_eq!(titles_sent(&harness), Vec::<String>::new(), "no new title while nothing changed");
        drop(holder);
        assert!(within(Duration::from_secs(10), || engine.midi_refusal().is_none()), "the engine takes the lock once its holder is gone: {:?}", engine.midi_refusal());
        harness.step();
        let retitled = titles_sent(&harness);
        assert!(
            matches!(retitled.as_slice(), [t] if t == &format!("PS-3300 Workstation ({}", &opened[opened.find(&port_off).unwrap()..])),
            "the next pass drops the refusal and keeps why MCP is off: {retitled:?}, opened as {opened}"
        );
    }

    /// The window's start and `--headless`'s start run the startup sweep of old takes and
    /// recordings, as `--mcp-stdio` does. Each is given a sweep of the test's own that counts, so
    /// the user's data folder is never read; MIDI and the audio hub are off, and the window's MCP
    /// server takes a free port, never 3300. What `run_gui` and `run_headless` pass is not seen
    /// here: outside the tests `StartupSweep` has only the user's data folder, and the process test
    /// `tests/startup_sweep.rs` sees `--headless` sweep. Seen failing with the sweep left out of
    /// `start_headless` (no sweep), and left out of `GuiStart::serve` (one sweep, the headless one).
    #[test]
    fn the_window_and_headless_run_the_startup_sweep() {
        static SWEPT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        fn counted() {
            SWEPT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let counted = StartupSweep::Counted(counted);
        let swept = || SWEPT.load(std::sync::atomic::Ordering::SeqCst);
        let dir = temp_dir("sweep");
        let cli = Cli::try_parse_from(["ps3300", "--headless", "--no-midi", "--no-audio-hub"]).unwrap();
        let (engine, _server) = start_headless(&cli, counted, test_home(&dir));
        let _stops = Stops(engine.clone());
        assert_eq!(swept(), 1, "--headless swept at its start");

        let window = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let _stops_window = Stops(window.clone());
        let ct = CancellationToken::new();
        let _cancel = ct.clone().drop_guard();
        let window_cli = Cli::try_parse_from(["ps3300", "--port", "0"]).unwrap();
        let _start = GuiStart::serve(window, &window_cli, ct, counted, test_home(&dir));
        assert_eq!(swept(), 2, "and the window at its start");
    }

    /// The profile `--tools` names reaches the server of every serving mode: the stdio
    /// bridge's options, `--headless`'s server and the window's (and its Stage session), each read
    /// from the `Cli` `main` resolves. MIDI and the audio hub are off, each sweep is the test's own
    /// and the window's port is a free one, never 3300. That `main` resolves it before a mode starts
    /// is the process test `tests/tool_profile.rs`. Seen failing with each mode's line taken out in
    /// turn: `opts.profile = cli.profile` in `stdio_options`, `.with_profile(cli.profile)` in
    /// `start_headless`, and `.with_profile(cli.profile)` in `GuiStart::serve`; each mode read All.
    #[test]
    fn the_tools_profile_reaches_the_server_of_every_serving_mode() {
        fn swept() {}
        let dir = temp_dir("profile");
        for (flag, want) in [("core", ToolProfile::Core), ("all", ToolProfile::All)] {
            let mut cli = Cli::try_parse_from(["ps3300", "--no-midi", "--no-audio-hub", "--port", "0", "--tools", flag]).unwrap();
            cli.profile = ToolProfile::resolve(cli.tools.as_deref()).unwrap();
            assert_eq!(stdio_options(&cli, &test_home(&dir)).profile, want, "--mcp-stdio with --tools {flag}");
            let (engine, server) = start_headless(&cli, StartupSweep::Counted(swept), test_home(&dir));
            let _stops = Stops(engine);
            assert_eq!(server.profile(), want, "--headless with --tools {flag}");
            let window = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
            let _stops_window = Stops(window.clone());
            let ct = CancellationToken::new();
            let _cancel = ct.clone().drop_guard();
            let start = GuiStart::serve(window, &cli, ct, StartupSweep::Counted(swept), test_home(&dir));
            assert_eq!(start.stage_server.profile(), want, "the window with --tools {flag}");
        }
    }

    /// The window's pages play through the window's own session. Through an assistant's, a
    /// performance the person opens is a run of no length, which ends at once, and a tuning they
    /// choose reads as the assistant's change. Seen failing with `new_session` in
    /// `GuiStart::serve`.
    #[test]
    fn the_window_s_pages_act_for_the_person() {
        fn swept() {}
        let dir = temp_dir("own-session");
        let cli = Cli::try_parse_from(["ps3300", "--no-midi", "--no-audio-hub", "--port", "0"]).unwrap();
        let window = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let _stops = Stops(window.clone());
        let ct = CancellationToken::new();
        let _cancel = ct.clone().drop_guard();
        let start = GuiStart::serve(window, &cli, ct, StartupSweep::Counted(swept), test_home(&dir));
        assert!(start.stage_server.acts_for_the_person());
    }

    /// A spike does not start while another process holds the MIDI lock: it says which process at
    /// once, rather than after waiting for a port. Then the gap `run_spike_with` names: the check
    /// finds the lock free and takes nothing, a process takes the lock before the spike's engine
    /// does, and that engine is refused, naming it, so nothing drives the synth twice. A lock and
    /// an out folder of the test's own, a port nothing listens on (never 3300), and a MIDI port name
    /// no port has.
    #[test]
    fn a_spike_names_the_process_holding_the_synth() {
        const TEST: &str = "startup_tests::a_spike_names_the_process_holding_the_synth";
        if held_for_parent() {
            return;
        }
        let dir = temp_dir("spike");
        let lock = dir.join("midi.lock");
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let opts = || spike::SpikeOptions {
            name: spike::SpikeName::ProgramRoundtrip,
            out_dir: dir.join("out"),
            port,
            engine: midi_on(&lock),
            audio_input: None,
            audio_channel: 0,
            max_minutes: None,
            only: Vec::new(),
        };
        let holder = Holder::start(TEST, &lock);
        let asked = Instant::now();
        let refused = run_spike_with(opts(), Arc::default()).expect_err("a spike with the synth held elsewhere does not start");
        let waited = asked.elapsed();
        let said = refused.to_string();
        assert!(said.contains(&format!("pid {} (", holder.pid())), "the refusal names the holder: {said}");
        assert!(waited < Duration::from_secs(2), "refused at once, not after waiting for a port: {waited:?}");
        drop(holder);

        assert!(within(Duration::from_secs(10), || authority::check(&lock).is_ok()), "a killed holder's lock is free");
        assert!(authority::check(&lock).is_ok(), "a check holds nothing after it");
        let late = Holder::start(TEST, &lock);
        let engine = Engine::start(EngineConfig { adopt_edit_buffer: true, ..opts().engine });
        let _stops = Stops(engine.clone());
        let refusal = engine.midi_refusal();
        assert!(
            matches!(&refusal, Some(Refused::Held { holder: Some(h), .. }) if h.starts_with(&format!("pid {} (", late.pid()))),
            "the spike's engine is refused, naming the process that took the lock in the gap: {refusal:?}"
        );
        assert!(!engine.status().midi_enabled, "and it drives nothing");
        engine.shutdown();
        drop(late);
    }
}
