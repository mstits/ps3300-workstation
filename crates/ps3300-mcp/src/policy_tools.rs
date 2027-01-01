//! run_policy and update_policy: a policy (`ps3300_core::policy`) runs as a job at 100 Hz, and
//! update_policy swaps a running one at a tick boundary. They sit on their own router
//! (`policy_router`), joined to the main one in `server.rs`.
//!
//! run_policy passes `admit` as a take of the whole run, so it needs the lease and the run is
//! charged to the governor as sound time at the start. The job runs on a thread of its own: each
//! 10 ms it reads the newest 40 ms of the hub's mic input through `ps3300_audio::voice::LiveVoice`,
//! the keys held on the synth's keyboard and the time, evaluates the policy, and writes what it
//! decides into the live patch without an undo entry, as a trajectory does. The worker sends it
//! through its dirty matrix (dedupe, 35 messages per tick) and the speaker saver.
//!
//! A policy may also read the hub's synth input (the synth's own output as the hub hears it)
//! with the same analysis (`synth_level_dbfs`, `synth_pitch_midi`, `synth_pitch_hz`,
//! `synth_band_dbfs` with band_hz, `synth_hf_centroid_hz`; no formants, unvoiced or consonant
//! input, which describe a voice, not a synth). The synth-reading rules get their own band list
//! (`Policy::synth_bands`) and are started only with the synth input open (`policy_can_start`),
//! as mic rules need the mic. A rule that reads the synth hears what the policy itself is
//! playing, which closes a loop; the level guard, the speaker saver and the run's length cap
//! what such a rule can do.
//!
//! A run that reads the mic reads it with the synth taken out, as the echo_cancel setting says
//! (`mic_echo`); a replayed take is read as it was recorded.
//!
//! Every run (run_policy, replay_voice and the window's Stage run) is watched by the level guard
//! (`Ps3300McpServer::guard_sound`, `GuardPolicy::EXPLORATION`) until its loop ends; the guard
//! stops it with a PANIC when the synth input is held over -3 dBFS or stops delivering, and the
//! run's result then gives the guard's message, which the window's Stage switch shows as why its
//! run ended (`window_policy_ended`).
//!
//! It stops at its length (at most 10 minutes for an agent's run; a mode started in the window has
//! none and runs until something else here stops it), on cancel_job or any PANIC, when the window takes
//! control or another session has it, when the speaker saver is turned off, when the mic of a policy
//! that sounds only with a voice stops delivering audio, or when a trajectory or MIDI file starts:
//! either rewrites the sound every tick, and a fine trajectory's dumps hold back the CCs of the
//! fields it streams, so the policy's writes would be lost while it still counted them as sent.
//! run_policy is refused while one plays, for the same reason.
//!
//! A policy whose keys suffice (`Policy::keys_suffice`: Talkbox, Match, Voice, Sing, Robot, Chirp,
//! chirp_voice and Weird) needs no mic. It starts without one, goes on when the mic stops, and takes up a mic
//! that delivers (`Ear`); the start's result, get_job and the window say the mic is missing.
//! A program's run hears the live mic only while the person allows that in Settings (`mic_rule`);
//! without it the mic is missing in the same way, and a policy that only a voice moves is refused.
//!
//! The window can press keys of its running mode on screen (`window_policy_keys`). The runner reads
//! them each tick beside the synth's own keys and plays them on LEFT. What ends them:
//! - the window lets go of a key, or stops saying which are down (`WINDOW_KEYS_LAST`): that tick.
//! - every stop of the run above, the window's own included (another mode, Off, the window
//!   closing): their note-offs go with the run's other notes, and the next run starts with none.
//! - the level guard: it stops the run with a PANIC.
//! - the window losing focus, and Stage closed: the window's own to say
//!   (`StageSwitch::let_go_keys` in the app), since the run goes on.
//!
//! What the mic hears passes three readings before it counts as a voice. Each does what the others
//! cannot:
//! - the canceller (`mic_echo`) takes the synth out of the sound itself, so the rules read the
//!   voice that is left. It needs the synth's audio input, and time to learn the room.
//! - the gate (`VoiceGate`, in `Ear`) knows how loud the room is and lowers what stands under it.
//!   It knows nothing of the synth, so it does not learn while a key is down or just after one.
//! - the hand-over (`key_voice::KeyLead`) judges what the first two let through. While the synth
//!   may be in the mic (`SynthInMic`: with no canceller, or one that has not found it) a pitch the
//!   synth sounds, no louder than the synth was, is the synth's.
//!
//! The window's HEARD is the last word of the three: a sound over the gate that the hand-over took
//! for the synth lights nothing (`Runner::hears_only_the_synth`).
//!
//! A run has one push, 0 to 1 (`ps3300_core::push`), which the runner reads each tick
//! (`push_at`). The window's (`window_policy_push`) comes before an agent's (update_policy's push),
//! which is there again when the window lets go. What ends the window's push is the list above:
//! - the window gives 0, or stops saying how far it is (`WINDOW_KEYS_LAST`).
//! - every stop of the run, PANIC, another mode and the level guard among them: what it moved goes
//!   back with the run's other fields and notes, and the next run starts with none.
//! - the window losing focus, and Stage closed (`StageSwitch::let_go_push`).
//!
//! An agent's push is held until it gives another, so its own silence does not end it: the run
//! does, at its length at the latest. A policy swapped in with no push of its own holds it unread.
//!
//! A policy with a phrase section says a saved sentence (`ps3300_core::phrase`). It writes nearly
//! every control, so it starts only once the synth's edit buffer is read, and it ends in two steps
//! (`Rest`): silent at the next tick, over once no key is down. What ends one:
//! - its length, the window's Stop (`rest_window_policy`) and cancel_job (`cancel_policy`): the two
//!   steps.
//! - Call opened, whichever way (`call_was_opened`): the two steps, by itself. A person's key keeps it
//!   silent and waiting, `LIFT_LIMIT` at the longest. Call stays as it was set. Over a sentence that ends
//!   already it changes nothing, and the log and the answer name it (`Rest::call`).
//! - a second Stop (`stop_window_policy`) and another sound in the place of its patch, a load, a
//!   program picked on the synth, Undo or an XY pad that moves a control among them
//!   (`SynthEngineState::sounds_replaced`): at once. A new sound is not held silent under a key.
//! - a second cancel_job, PANIC, the level guard, a trajectory or MIDI file and the window taking
//!   control: at once, by a PANIC or a playback.
//! - a synth that is gone or came back (`Engine::route_generation`): at once.
//! - a key still down `LIFT_LIMIT` after the first step: the end comes under it, and the log says so.
//! - its volumes not shut `SHUT_LIMIT` after the lift, with the MIDI worker stuck: the end comes all the
//!   same, and the log says so.
//! - another sentence swapped in: the run goes on with that one. While it is ending a swap and a move
//!   are refused (`SlotState::closed`), and a policy with no sentence always is (`SENTENCE_STAYS`).
//!
//! What the synth held between two MIDI steps goes back by one 41h dump (`ps3300_midi::engine`'s
//! fine_return). A PANIC, a playback, a new sound and a lost synth always leave it out, and an end
//! under a key does. The report says which it was (`between_steps`).
//!
//! Its moves (`move_window_phrase`, update_policy's phrase) go to the runner through the slot, add
//! up between two ticks, and end with the policy they were made on.
//!
//! Stage pins its ready connection and stop count through character loading.
//! Setup, optional detuning and the launch share one revocable operation. A
//! stop before the restore ticket drops the start sender. After arming,
//! the restore slot and operation guard each edit and the runner checks
//! them again before playing. A disconnected Stage may request a fresh job.
//!
//! However it stops, every field the run moved (its outputs, its setup and an update_policy's
//! setup) goes back to its value from before the run, through the engine's restore
//! (`Engine::try_arm_policy_restore`, `ps3300_core::policy::RunRestore`). A field whose live value is no
//! longer the one the run left there was moved by someone else and is kept: a knob in the window,
//! an edit, or a control change the synth's own port sent, which the engine logs for the mixer.
//! The channel volumes go back to where they are set, by whoever set them last.
//! Each run's start and end are logged, the end with its reason and the fields kept. Per stop:
//! - its length, cancel_job, the speaker saver turned off, the mic stopping: the runner puts them
//!   back as its loop ends.
//! - any PANIC, a second cancel_job, and the window taking control (which ends the lease through a PANIC):
//!   `Engine::stop_and_panic` puts them back before the notes stop, under the lock the runner
//!   writes through, so no tick lands after. A knob the person turned keeps their value.
//! - a trajectory starting: `Engine::play_trajectory_at` puts them back before the trajectory
//!   reads the patch it starts from. A later restore could leave the gesture interpolating
//!   from the run's temporary values (for example, silent mixer channels).
//! - a MIDI file starting: `Engine::play_sequence_patched` puts them back before the file's patch
//!   goes in, so the patch wins where it sets a field.
//! - a panic on the runner's thread: the loop's drop guard, and the run's end (`RunEnd`) after it.
//! - its job's call dropped (asked to stop and not ended in `jobs::CANCEL_GRACE`): the runner's
//!   thread goes on to its next look at the PANIC that asked, and does everything above itself.
//! - its job gone before the run was let go: `let_go` puts back what the setup moved.
//!
//! What is left after the loop (update_policy's way in, the replay's mic and files, the vocoder) is
//! ended on the runner's thread by `RunEnd`. Dropped before that thread began, it closes the way in
//! and gives back the fields and the mic, and saves nothing. The vocoder alone does not wait for a
//! loop that hangs: it plays on this computer, so the job's call stops it when it is dropped
//! (`RunVocoder`), and the thread still saves the words made until then. The next run waits for the
//! hung one (`run_still_lives`), since the Mic role is not back before its thread ends.
//!
//! A process that ends sends PANIC first when a run is going (the window closing, `--headless` and
//! the stdio bridge, its client gone included), which puts them back. One that is killed puts
//! nothing back. Neither the run nor its restore makes an undo entry, its setup and a detune
//! included: it gives everything back, so Undo and Redo after it hold what they held before. What
//! the player does meanwhile goes through their own sound (`SynthEngineState::own_patch`), and so
//! does everything they save.
//!
//! The mixer is the person's. A channel volume they set is the most the run reaches on that panel,
//! and a panel they switched off is not switched on by a setup; what the run starts with, and each
//! way the setting ends or survives, is in `ps3300_core::run_mixer`. So the runner's rules read the
//! volumes they asked for (`SynthEngineState::run_view`) and not the levels that sound, or a volume
//! read back would be scaled twice. A policy that plays a panel switched off goes on without it, and
//! the log, get_job's `panels_off` and the window say so (`Policy::panels_off`).
//!
//! Notes a run plays (mirrored keys, a switch's cluster) go through the same restore: each stop
//! sends their note-offs before the fields go back. Each run holds a `RestoreTicket`, so a run
//! that has ended cannot end the restore of the run after it.
//!
//! The window's Stage switch starts a run too (`start_window_policy`): no lease, no governor
//! charge, and while it runs `admit` and acquire_control refuse every agent (the window wins).
//! For analog speech `start_private_instrument_policy` adds a private Call guard.
//! The worker ends on a lost or replaced mic or return, or a new stream
//! error on either, even if callbacks resume. RunEnd releases the guard
//! after restoration, even when the job is dropped or panics. The window
//! may approve one raw return while the job and restore ticket remain live.
//! That approval expires before restoration. Ordinary Call stays muted.
//! Turning the switch off or to another mode (`stop_window_policy`) sets the slot's stop flag
//! with the switch's reason, and the runner ends at its next tick with the restore; the job reads
//! as stopped, not failed. A PANIC still stops it. It has no length, so nothing it keeps may grow
//! with time: the latency samples are the newest `MAX_LATENCY_SAMPLES`, and what the runner learns
//! of the voice fades (`policy::LEARNED_READINGS`, `VOICE_PROFILE_MAX_READINGS`).
//!
//! replay_voice runs a factory policy at a sensitivity (`policy::factory_at`: a Stage mode as the
//! window runs it, or chirp_voice, which the window does not run) on a recorded voice instead of the mic:
//! it puts a synthetic input in the hub's Mic role (`MicSwap`), fed in real time from the WAV at
//! the file's own rate by a thread of its own, and runs the policy as run_policy does for the
//! file's length plus `REPLAY_TAIL_S`. The live reader works at the input's rate, and a corpus
//! take replayed at 48 kHz and at 192 kHz gives the same note events
//! (`sing1b_reads_the_same_at_48_and_192_khz`), so the file is not resampled. The swap is a drop
//! guard held by the run. It conditionally restores the previous input on any exit, including
//! every stop listed above (cancel_job, PANIC, the window, the saver, a playback starting), a
//! panic on the runner's thread, a launch refused after admit (the run is dropped unlaunched), and
//! a refusal after the swap (the guard is dropped on return). Only an input still the replay's is
//! put back: a mic opened during the replay stays. The policy and the vocoder both read the replay's
//! input itself and not the role, so such a mic changes nothing they hear. With no mic open before,
//! the replay input is closed and the role left empty. With save_wav the job writes the synth input
//! and the replayed voice once the mic is back, from the voice's first sample to the run's end
//! however it ended, equally long (`ps3300_audio::hub::stretch_from`). A run with the vocoder writes
//! a third file, the vocoder's own sound, as long as they are and laid on the synth's by the count
//! of samples (`VocoderRun::beside`): the words are in neither of the other two, since the computer
//! makes them and the synth plays the plain chord. A synth input that changes in the run is
//! followed, and the files hold it from the change on, with a warning. The synth file also
//! reports stream errors and gaps since admission separately from controller reads. No file is replaced: a name
//! already there gets a number (`SaveAs::claim`), and the result says so.
//!
//! Latency: for every CC it writes, the runner notes when the newest input sample it read arrived
//! (the hub's callback clock; the mic's when the policy reads it, else the synth input's) and
//! finds the moment the worker's flush sent that CC
//! (`Engine::cc_last_sent`). The report gives the spread of those gaps, the analysis windows'
//! lag on top, an estimate for the slowest voice path and one for each voice or synth input (`voice_paths`:
//! voice mode's consonant level is its fastest), and the synth's own 8.2 ms from MIDI to sound (reference/measured-response.md,
//! spike f), so the Phase 3 exit, voice in to measured synth response under 40 ms, can be checked
//! on hardware against these numbers.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ps3300_audio::call::CallDevices;
use ps3300_audio::consent::{Recording, Source};
use ps3300_audio::look::{LookCell, LookWatch};
use ps3300_audio::vocoder::{Hear, Shape, VocoderOn, VocoderRun};
use ps3300_audio::voice::{LiveVoice, LiveVoiceFrame};
use ps3300_audio::{AudioHub, GuardPolicy, HubInput, REWIND_SECONDS, Role};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::cc::{self, panel};
use ps3300_core::hands::HeldBack;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::performance::{CALL_OPENED, OffCall};
use ps3300_core::phrase::{LivePhrase, PhraseMove, PhraseTuning};
use ps3300_core::policy::{self, Files, GestureMove, Policy, PolicyInputs, PolicySpec, RestoreOutcome, Runner, TICK_HZ};
use ps3300_core::run_mixer::is_volume;
use ps3300_core::push::Push;
use ps3300_core::settings::Singing;
use ps3300_core::voice_match::MatchLook;
use ps3300_midi::{EchoStatus, Engine, PolicyStatus, RestoreTicket, RunRecorder};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock::unix_ms;
use crate::hand_hold;
use crate::jobs::JobFuture;
use crate::mic_echo::MicEcho;
use crate::server::{Admitted, Ps3300McpServer, Use, fail, ok};
use crate::session_tools::VOCODER_STEM;
use crate::shown::name_of;
use crate::voice_gate::VoiceGate;

mod attack_trace;
mod gesture;
mod mic_rule;
mod note_trace;
mod say_timing;

pub use gesture::expression_of;
use mic_rule::Permits;
pub(crate) use mic_rule::without_the_voice;
use say_timing::{SHUT_LIMIT, Step, Watch, volumes_left};

/// Longest run of an agent's, seconds.
pub const MAX_POLICY_S: f64 = 600.0;
/// Run length when none is given, seconds.
pub const DEFAULT_POLICY_S: f64 = 120.0;
/// The synth's response from MIDI note-on to audio onset, ms: mean of 20 notes on key 81, an
/// upper bound since it includes the audio input's own delay (reference/measured-response.md,
/// spike f, 2026-12-09).
pub const SYNTH_RESPONSE_MS: f64 = 8.2;
/// The Phase 3 exit: voice in to measured synth response, ms.
pub const LATENCY_BUDGET_MS: f64 = 40.0;
/// A written CC not seen leaving within this long is no longer waited for.
const LATENCY_GIVE_UP: Duration = Duration::from_secs(1);
/// Most latency samples kept, one per CC, the newest; the report says how many it holds.
const MAX_LATENCY_SAMPLES: usize = 20_000;
/// get_job's live view is refreshed every this many ticks.
const LIVE_EVERY: u64 = 25;
/// What the window shows of the voice is refreshed every this many ticks, 20 times a second.
const VOICE_EVERY: u64 = 5;
/// How much of what the mic heard before a run tells it of the room, seconds.
const ROOM_BEFORE_S: f32 = 4.0;
/// What plays and rewrites the sound now, by name: "trajectory Cluster to Chord", "MIDI file song".
/// `None` when neither a trajectory nor a MIDI file plays.
fn playing_by_name(st: &ps3300_midi::EngineStatus) -> Option<String> {
    let trajectory = st.trajectory.as_ref().map(|t| format!("trajectory {}", t.name));
    trajectory.or_else(|| st.midi_playback.as_ref().map(|m| format!("MIDI file {}", m.name)))
}

/// The trajectory or MIDI file that stops the run holding `ticket`, by name. Read first from the
/// run's own restore (`Engine::restored_by`): the engine notes there what started as it puts the
/// run's fields back, which is before its status shows the playback and stays after a playback
/// that ended at once has left the status. Then from the status (`playing_by_name`), for a
/// playback that started before the run armed its restore.
fn stopped_by_playback(engine: &Engine, ticket: RestoreTicket, st: &ps3300_midi::EngineStatus) -> Option<String> {
    engine.restored_by(ticket).or_else(|| playing_by_name(st))
}

/// Why a run stops when a trajectory or a MIDI file starts, naming the one that did
/// (`stopped_by_playback`), so the window's Stage switch can say what stopped its mode. With no
/// name (the run's restore is no longer its own and nothing plays) it says only that one started.
fn overwrites(started: Option<String>) -> String {
    let what = started.unwrap_or_else(|| "a trajectory or a MIDI file playback".into());
    format!(
        "{what} started, and it rewrites the sound every tick (a fine trajectory's dumps also hold back the CCs of the \
         fields it streams), so the policy's writes would be lost"
    )
}

fn tick() -> Duration {
    Duration::from_secs_f64(1.0 / TICK_HZ)
}

/// The synthetic takes shared by replay_voice and learn_character. A missing bundle
/// resource leaves recordings and the approved input folder available.
pub fn corpus_dir() -> Option<PathBuf> {
    ps3300_core::paths::bundled_or_checkout_resource("corpus/voice").filter(|dir| dir.is_dir())
}

/// Silence fed after the take in a replay_voice run, s: room for the last note's release and for
/// the runner to see the voice end before the run's length.
pub const REPLAY_TAIL_S: f64 = 1.0;
/// The replay input is fed in blocks of this much audio, s, as a device callback delivers it.
const REPLAY_BLOCK_S: f64 = 0.001;

/// The WAV replay_voice reads: a corpus name ("sing1b") or a .wav path, relative to corpus/voice
/// or to the app's recordings folder (`recordings`), or absolute under either or under the
/// approved input folder. The corpus comes first, so its names mean its takes whatever the
/// person has recorded.
fn replay_file(recordings: &SaveJail, file: &str) -> Result<PathBuf, String> {
    let f = file.trim();
    let name = if Path::new(f).extension().is_none() && !f.contains(['/', '\\']) { format!("{f}.wav") } else { f.to_string() };
    let corpus = SaveJail::new("replay_voice file", corpus_dir(), vec![]).require_extension("wav");
    corpus.resolve_existing(&name).or_else(|first| {
        recordings.resolve_existing(&name).map_err(|second| {
            if corpus.default_root().is_none() {
                return format!("The voice corpus (corpus/voice) is unavailable. {second}");
            }
            let folder = recordings.default_root().map_or_else(|| "which this system does not have".to_string(), |d| d.display().to_string());
            format!("{first} Nor is it in the app's recordings folder, {folder}")
        })
    })
}

/// The files save_wav writes, `<stem>_<role>.wav` each, in one folder.
struct SaveAs {
    dir: PathBuf,
    stem: String,
    ext: String,
}

/// The names one save holds, each an empty file until its sound is written over it. Whatever is
/// still empty when this is dropped is taken away.
struct Claimed {
    /// The stem the files have, the one asked for or that with a number.
    stem: String,
    paths: Vec<PathBuf>,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        for p in self.paths.iter().filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == 0)) {
            let _ = std::fs::remove_file(p);
        }
    }
}

impl SaveAs {
    /// Read from save_wav, each file's name checked by `jail`.
    fn new(jail: &SaveJail, save_wav: &str, roles: &[&str]) -> Result<Self, String> {
        let name = save_wav.trim();
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let (mut dir, mut base) = (PathBuf::new(), String::new());
        for role in roles {
            let end = format!("_{role}.{ext}");
            let path = jail.resolve(&format!("{stem}{end}")).map_err(|e| e.0)?;
            dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            let file = path.file_name().unwrap_or_default().to_string_lossy();
            base = file.strip_suffix(&end).unwrap_or(&file).to_string();
        }
        Ok(Self { dir, stem: base, ext: ext.to_string() })
    }

    fn path(&self, stem: &str, role: &str) -> PathBuf {
        self.dir.join(format!("{stem}_{role}.{}", self.ext))
    }

    /// Whether a file has one of the names asked for now.
    fn taken(&self, roles: &[&str]) -> bool {
        roles.iter().any(|r| self.path(&self.stem, r).symlink_metadata().is_ok())
    }

    /// Take the names for `roles`: the stem asked for, or the first of `<stem>-2`, `<stem>-3` and
    /// so on with none of them there. Each name is made as a new file, which fails where one is,
    /// so a file that came while the run played is left alone too. A tool that replaces the file
    /// at its path (capture_last) could still land on a name between here and the write.
    fn claim(&self, roles: &[&str]) -> Result<Claimed, String> {
        'next: for n in 1..=9999 {
            let stem = if n == 1 { self.stem.clone() } else { format!("{}-{n}", self.stem) };
            let mut held = Claimed { stem, paths: Vec::new() };
            for role in roles {
                let path = self.path(&held.stem, role);
                match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                    Ok(_) => held.paths.push(path),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue 'next,
                    Err(e) => return Err(format!("{}: {e}", path.display())),
                }
            }
            return Ok(held);
        }
        Err(format!("{} and its numbers up to 9999 are all taken in {}", self.stem, self.dir.display()))
    }
}

/// The samples of the WAV `replay_file` resolved, read as a reference WAV is: through
/// `server::reference_wav`, so a file over its 256 MiB cap is refused before it is read.
fn read_replay_wav(path: &Path, check: impl FnOnce(&Path, ps3300_audio::consent::Source) -> Result<(), String>) -> Result<(Vec<f32>, u32), String> {
    let path = crate::server::reference_wav(path)?;
    let mut file = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    if len > crate::server::MAX_REFERENCE_WAV_BYTES {
        return Err(format!("The input changed and is too large ({len} bytes). Nothing was read."));
    }
    // Use the same handle for both steps, even if the path is replaced during approval.
    check(&path, ps3300_audio::wav::source(&mut file))?;
    ps3300_audio::wav::read_mono_file(&path, file, None)
}

/// A replay's input that may be in a Mic role, and the input that role goes back to after it.
/// Serialize settings adoption with the two short replay role changes.
/// Ownership itself lives in the hub, including refusal of a second replay.
fn swapped() -> std::sync::MutexGuard<'static, ()> {
    static SWAPPED: Mutex<()> = Mutex::new(());
    SWAPPED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a replay holds `hub`'s Mic role. No replay takes or gives back a role while the answer's
/// first part is held.
pub(crate) fn mic_is_replayed(hub: &AudioHub) -> (impl Sized + use<>, bool) {
    let swapped = swapped();
    (swapped, hub.replaying_voice())
}

/// The hub's Mic role handed to a take played in real time, for replay_voice. Given back when
/// dropped: the input that was there before goes back, or with none the role is left empty, as
/// long as the role still holds the replay's input.
pub(crate) struct MicSwap {
    hub: Arc<AudioHub>,
    /// The input displaced by this replay. A second replay cannot take the role.
    previous: Option<Arc<HubInput>>,
    input: Arc<HubInput>,
    stop: Arc<AtomicBool>,
    /// Set when the run's loop starts: the feeder moves from silence to the take.
    play: Arc<AtomicBool>,
    /// The input's sample the take began at, once it has.
    began: Arc<OnceLock<u64>>,
    /// Original length, before the feeder pads its last block and the release tail.
    source_samples: u64,
    feeder: Option<std::thread::JoinHandle<()>>,
    /// What giving it back did, once done.
    given_back: Option<String>,
}

impl MicSwap {
    /// Put an input fed from `x` at `sr` in the Mic role. It delivers silence until `play` is
    /// set, then the take, then silence until dropped, in real time.
    pub(crate) fn start(hub: &Arc<AudioHub>, name: &str, x: Vec<f32>, sr: u32) -> Result<Self, String> {
        let (input, mut w) = HubInput::replay_voice(name, sr);
        let source_samples = x.len() as u64;
        let (stop, play) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let block = ((REPLAY_BLOCK_S * f64::from(sr)).round() as usize).max(1);
        let began = Arc::new(OnceLock::new());
        let (halt, go, first) = (stop.clone(), play.clone(), began.clone());
        let feeder = std::thread::Builder::new()
            .name("ps3300-replay-mic".into())
            .spawn(move || {
                let start = Instant::now();
                let (mut pushed, mut from) = (0usize, None::<usize>);
                let mut buf = vec![0.0f32; block];
                while !halt.load(Ordering::SeqCst) {
                    let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as usize + block;
                    while pushed < due {
                        if from.is_none() && go.load(Ordering::SeqCst) {
                            // This thread alone writes the input, so its count is the input's.
                            from = Some(*first.get_or_init(|| pushed as u64) as usize);
                        }
                        for (k, v) in buf.iter_mut().enumerate() {
                            *v = from.and_then(|f| x.get(pushed + k - f)).copied().unwrap_or(0.0);
                        }
                        w.push(&buf);
                        pushed += block;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
            .map_err(|e| format!("The replay reader could not start: {e}"))?;
        input.wait_for_audio(0, Duration::from_secs(1));
        let previous = {
            let swapped = swapped();
            // Stage can reserve the microphone while the feeder starts.
            // Refuse before publishing the new input, even for a single tick.
            match hub.try_swap_replay_mic(input.clone()) {
                Ok(old) => old,
                Err(why) => {
                    drop(swapped);
                    stop.store(true, Ordering::SeqCst);
                    let _ = feeder.join();
                    return Err(why);
                }
            }
        };
        tracing::info!(replay = %input.device, live_mic = previous.as_ref().map(|p| p.device.as_str()), "replay_voice: the hub's mic role holds the replay");
        Ok(Self { hub: hub.clone(), previous, input, stop, play, began, source_samples, feeder: Some(feeder), given_back: None })
    }

    /// Stop the feeder and give the Mic role back. Says what it did; once only.
    fn give_back(&mut self) -> String {
        if let Some(done) = &self.given_back {
            return done.clone();
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.feeder.take() {
            let _ = h.join();
        }
        let swapped = swapped();
        let ours = self.hub.restore_replay_mic(&self.input, self.previous.clone());
        let done = match (&self.previous, ours) {
            (Some(p), true) => {
                format!("the live mic input ({}) is back", p.device)
            }
            (None, true) => {
                "no mic input was open before; the replay input is closed and the role empty".to_string()
            }
            (_, false) => "another mic input was opened during the replay and is kept".to_string(),
        };
        drop(swapped);
        tracing::info!(replay = %self.input.device, "replay_voice: {done}");
        self.given_back = Some(done.clone());
        done
    }
}

impl Drop for MicSwap {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// A replay_voice run: the swapped mic, held by the run, and what to report and save at its end.
struct Replay {
    swap: MicSwap,
    center_entry: Option<center_entry::Entry>,
    pitch_grid: bool,
    pitch_fall: bool,
    pitch_lead: bool,
    /// The input at admission, without holding a replaced device open.
    synth_start: Option<(u64, ps3300_audio::HubStats)>,
    /// A physical microphone can be assigned to the synth input too.
    mic_return: Option<(u64, Recording)>,
    note_trace_ms: Option<u32>,
    attack_trace_ms: Option<u32>,
    file: PathBuf,
    sample_rate: u32,
    seconds: f64,
    factory: String,
    sensitivity_db: f32,
    /// Where save_wav puts the synth, the replayed voice and Vocoder's words.
    save: Option<SaveAs>,
    /// Keys the run holds as if on the keyboard (`hold_keys`), sorted, each once.
    hold_keys: Vec<u8>,
    /// The policy has a key voice, which speaks from the keys in the take's pauses.
    keys_speak: bool,
}

/// The files save_wav writes: the vocoder's only for a run that has one.
fn save_roles(vocoder: bool) -> &'static [&'static str] {
    if vocoder { &["synth", "mic", VOCODER_STEM] } else { &["synth", "mic"] }
}

/// What every answer about a run with the vocoder says of the synth's own speakers.
const PLAIN_CHORD: &str = "The synth's own speakers play the plain chord, which can cover the words";

/// What a run with the vocoder leaves for its report, read while the vocoder still runs.
struct Words {
    /// The vocoder's run, which keeps its sound; `None` if none started.
    run: Option<Arc<VocoderRun>>,
    /// What of the run its sound leaves out, when it leaves any.
    missing: Option<&'static str>,
    /// Where the words came out on this computer, in a sentence.
    heard: String,
}

/// Said of a words file whose vocoder went before its run.
const VOCODER_WENT: &str = "the vocoder stopped before the run ended, so this file is silent from there on";

impl Words {
    fn of(server: &Ps3300McpServer, vocoder: &VocoderOn) -> Self {
        let run = vocoder.run();
        let missing = match &run {
            Some(r) if !r.runs() => Some(VOCODER_WENT),
            Some(_) if vocoder.began_again() => {
                Some("the synth's audio input changed during the run, or the vocoder failed and began again, so this file is silent up to there")
            }
            _ => None,
        };
        let heard = match vocoder.local_monitor() {
            Some((opened, report)) => local_output_summary(&opened, report.active.is_some(), (server.hear_vocoder().on)()),
            None => "The local monitor belongs to a different run".into(),
        };
        Self { run, missing, heard }
    }
}

/// A run's software vocoder, held by the loop's thread and by the job's call that waits for it:
/// the first of the two to end stops it, and leaves its words for the thread's report.
#[derive(Clone)]
struct RunVocoder {
    job: Ps3300McpServer,
    held: Arc<Mutex<(Option<VocoderOn>, Option<Words>)>>,
}

impl RunVocoder {
    fn new(job: Ps3300McpServer, on: VocoderOn) -> Self {
        Self { job, held: Arc::new(Mutex::new((Some(on), None))) }
    }

    /// Stop the vocoder if it still runs, and give the words it leaves, once.
    fn take_words(&self) -> Option<Words> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(on) = held.0.take() {
            held.1 = Some(Words::of(&self.job, &on));
        }
        held.1.take()
    }

    /// Stop the vocoder of a run that goes on without its job, and keep its words for the thread.
    fn cut_short(&self) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let Some(on) = held.0.take() else { return };
        // Where they were heard is for the report, which the job no longer waits for.
        held.1 = Some(Words { run: VocoderOn::run(&on), missing: Some(VOCODER_WENT), heard: "The vocoder was stopped with the run's job".into() });
        drop(on);
        tracing::warn!("a policy run's job ended while its loop still ran, so its vocoder was stopped");
    }
}

/// The waiting side's hold on a run's vocoder: dropped with the job's call.
struct CutsVocoder(Option<RunVocoder>);

impl Drop for CutsVocoder {
    fn drop(&mut self) {
        if let Some(v) = &self.0 {
            v.cut_short();
        }
    }
}

/// A local stream can open and never get a callback. Neither proves audible words.
fn local_output_summary(outputs: &[String], at_the_end: bool, on: bool) -> String {
    let opened = if outputs.is_empty() {
        "No local output opened".to_owned()
    } else {
        format!("Opened {}", outputs.join(", then "))
    };
    let end = if at_the_end {
        "Recent callback at the end"
    } else if on {
        "No recent callback at the end. Check the local output"
    } else {
        "No recent callback at the end. Local monitoring off"
    };
    format!("{opened}. {end}")
}

/// Replay reports its plan before any device has to open.
fn local_output_plan(hear: &Hear) -> String {
    if !(hear.on)() { return "Local monitoring disabled because hear_vocoder is off".into(); }
    let picked = (hear.output)();
    match (hear.resolve(picked.clone()), picked) {
        (Some(on), Some(picked)) if on != picked => format!("Local target {on} (fallback from {picked})"),
        (Some(on), _) => format!("Local target {on}"),
        (None, _) => {
            tracing::warn!("replay_voice: no eligible local output");
            "No local target. Pick headphones or speakers under Vocoder and loop output in Settings. PS-3300 Call is excluded".into()
        }
    }
}

/// One saved file as the report gives it.
fn saved_file(input: &str, path: &Path, x: &[f32], sample_rate: u32) -> Value {
    json!({ "input": input, "saved_wav": path.display().to_string(), "sample_rate": sample_rate,
        "seconds": (x.len() as f64 / f64::from(sample_rate) * 1000.0).round() / 1000.0 })
}

impl Replay {
    /// What an answer says of the replay. It goes in the job, which every session can read, so the file
    /// is given by its name: its path holds the person's user name and folders.
    fn about(&self) -> Value {
        let mut about = json!({
            "file": name_of(&self.file),
            "sample_rate": self.sample_rate,
            "seconds": (self.seconds * 1000.0).round() / 1000.0,
            "factory": self.factory,
            "sensitivity_db": self.sensitivity_db,
            "hold_keys": self.hold_keys,
            "keys_speak": self.keys_speak,
        });
        if let Some(from) = self.note_trace_ms {
            about["note_trace_ms"] = json!(from);
        }
        if self.pitch_grid {
            about["pitch_grid"] = json!(true);
            if let Some(entry) = self.center_entry {
                about["center_entry"] = json!(entry);
            }
            if self.pitch_fall {
                about["pitch_fall"] = json!(true);
            }
            if self.pitch_lead {
                about["pitch_lead"] = json!(true);
            }
        }
        if let Some(from) = self.attack_trace_ms {
            about["attack_trace_ms"] = json!(from);
        }
        about
    }

    /// Give the mic back, then save the synth, the replayed voice and the vocoder's `words` if
    /// asked, and say where the words came out. For the report. Waits for the files.
    fn finish(mut self, hub: &AudioHub, words: Option<Words>) -> Value {
        let mut out = self.about();
        out["mic"] = json!(self.swap.give_back());
        let (heard, made) = words.map_or((None, None), |w| (Some(w.heard), w.run.map(|r| (r, w.missing))));
        let mut kept = "No file keeps them: run it again with save_wav for one".to_string();
        if let Some(save) = self.save.take() {
            kept = "No file holds them, and saved says what was written".into();
            let (voice, began) = (self.swap.input.clone(), self.swap.began.get().copied());
            // The words are cut from the synth's input their vocoder read.
            let synth = made.as_ref().map(|(sung, _)| sung.synth().clone()).or_else(|| hub.input(Role::Synth));
            let wrote = catch_unwind(AssertUnwindSafe(|| self.write(&save, synth.as_deref(), &voice, began, made)));
            out["saved"] = match wrote.unwrap_or_else(|_| Err("the write failed; the app's log says more".into())) {
                Ok(v) => {
                    tracing::info!(file = %self.file.display(), "replay_voice: the run's files are saved in {}", save.dir.display());
                    if let Some(f) = v["files"].as_array().and_then(|f| f.iter().find(|f| f["input"] == VOCODER_STEM)) {
                        kept = format!("{} holds them alone: play it back with the synth silent", f["saved_wav"].as_str().unwrap_or_default());
                    }
                    v
                }
                Err(e) => {
                    tracing::warn!(file = %self.file.display(), "replay_voice: the run's files were not all saved: {e}");
                    json!({ "error": format!("{e}. The files were not all saved, and no file there before was changed. Run it again, or save somewhere else with save_wav") })
                }
            };
        }
        if let Some(heard) = heard {
            out["words"] = json!(format!("{heard}. {PLAIN_CHORD}. {kept}."));
        }
        out
    }

    /// Write what the run left in the hub since the voice's sample `began` to `save`'s files, each
    /// under a name no file has. `made` is the vocoder's run, and what its sound leaves out.
    fn write(&self, save: &SaveAs, synth: Option<&HubInput>, voice: &HubInput, began: Option<u64>, made: Option<(Arc<VocoderRun>, Option<&str>)>) -> Result<Value, String> {
        use ps3300_audio::wav::{write_mono, write_recording};
        let began = began.ok_or("the run ended before its voice began, so there is nothing to save")?;
        // With no synth input the voice stands in for it, for the moment the files end at.
        let stretch = ps3300_audio::hub::stretch_from(synth.unwrap_or(voice), voice, began);
        // Sample health with the audio, before writing any files. A fresh
        // callback can hide a device fault from the liveness test alone.
        let health = synth.map(|s| self.synth_health(s));
        if stretch.voice.is_empty() {
            return Err("the synth's audio input had stopped before the voice began, so there is nothing to save".into());
        }
        let words = made.as_ref().map(|(sung, _)| sung.beside(&stretch));
        let (synth_samples, voice_samples) = (stretch.synth, stretch.voice);
        // Check the handle actually read, including a Vocoder run's original
        // carrier. Never acquire a fresh grant for an already completed take.
        let hub = &self.swap.hub;
        let recording = if let Some((version, permit)) = &self.mic_return {
            permit.check()?;
            if !hub.versioned_input(Role::Synth).is_some_and(|(input, now)| {
                *version == now && synth.is_some_and(|s| std::ptr::eq(input.as_ref(), s))
            }) {
                return Err("The synth input changed during playback. Run the replay again".into());
            }
            permit.clone()
        } else if synth.is_some_and(|s| Source::input(hub, Role::Synth, s).private()) {
            return Err("The synth input now includes a microphone. Review the inputs before replaying".into());
        } else {
            Recording::local(Source::Unclassified)
        };
        let mut roles = vec!["mic"];
        roles.extend(synth.map(|_| "synth"));
        roles.extend(made.as_ref().map(|_| VOCODER_STEM));
        let held = save.claim(&roles)?;
        let at = |role: &str| save.path(&held.stem, role);
        write_mono(&at("mic"), &voice_samples, voice.sample_rate)?;
        let mut files = vec![saved_file("replayed voice", &at("mic"), &voice_samples, voice.sample_rate)];
        if let Some((s, (live, counters, warning))) = synth.zip(health) {
            write_recording(&at("synth"), &synth_samples, s.sample_rate, &recording)?;
            let mut f = saved_file("synth", &at("synth"), &synth_samples, s.sample_rate);
            f["device"] = json!(s.device);
            f["channel"] = json!(u32::from(s.channel) + 1);
            f["live"] = json!(live);
            f["input_health"] = counters;
            if let Some(why) = warning {
                tracing::warn!(input = %s.device, "replay_voice: {why}");
                f["warning"] = json!(why);
            }
            files.push(f);
        }
        if let Some(((sung, missing), x)) = made.zip(words) {
            let rate = sung.output().sample_rate;
            write_recording(&at(VOCODER_STEM), &x, rate, &recording)?;
            let mut f = saved_file(VOCODER_STEM, &at(VOCODER_STEM), &x, rate);
            f["holds"] = json!("the words, as the computer made them");
            if let Some(why) = missing {
                tracing::warn!("replay_voice: {}: {why}", at(VOCODER_STEM).display());
                f["warning"] = json!(format!("{why}. The app's log says more. Run it again for the whole of it"));
            } else if x.iter().all(|v| *v == 0.0) {
                f["warning"] = json!("this file is silent: the voice or the synth's input was");
            }
            files.push(f);
        }
        let mut v = json!({ "files": files, "one_clock": "the files begin as the voice does and are equally long, the synth's and the voice's laid together by the hub's callback clock. The words lie on the synth's file, and some milliseconds either side of the voice" });
        if synth.is_none() {
            v["warning"] = json!("the audio hub has no synth input open, so the synth was not saved");
        }
        if held.stem != save.stem {
            v["renamed"] = json!(format!("{} was taken, so these files are named {}. The files there before are as they were", save.stem, held.stem));
        }
        Ok(v)
    }

    /// Compare the exact source of the saved samples with the one at
    /// admission. A reader overrun belongs to another consumer of this ring.
    fn synth_health(&self, synth: &HubInput) -> (bool, Value, Option<&'static str>) {
        let live = synth.is_live();
        let current = self.swap.hub.versioned_input(Role::Synth);
        let Some((_, base)) = self.synth_start.as_ref().filter(|(version, _)| {
            current.as_ref().is_some_and(|(input, now)| now == version && std::ptr::eq(input.as_ref(), synth))
        }) else {
            return (live, json!({"same_stream": false}), Some("The synth input changed. Exclude this recording from comparisons."));
        };
        let end = synth.stats();
        let stream_errors = end.stream_errors - base.stream_errors;
        let dropped_callbacks = end.dropped_callbacks - base.dropped_callbacks;
        let dropped_frames = end.dropped_frames - base.dropped_frames;
        let warning = (stream_errors != 0 || dropped_callbacks != 0 || dropped_frames != 0)
            .then_some("The synth input reported a stream error or missing audio. Use this recording for diagnosis only.");
        (live, json!({
            "same_stream": true, "stream_errors": stream_errors,
            "dropped_callbacks": dropped_callbacks, "dropped_frames": dropped_frames
        }), warning)
    }
}

/// Running policies that update_policy may swap, by job id, shared by every clone of the server.
#[derive(Debug, Clone, Default)]
pub struct Policies {
    inner: Arc<Mutex<HashMap<String, Slot>>>,
    /// Match as its run goes, for the figure of it.
    match_look: Arc<LookCell<MatchLook>>,
    /// What played last, for a performance to keep.
    pub(crate) played: crate::performance_tools::Played,
}

/// A run as update_policy sees it.
#[derive(Debug)]
struct SlotState {
    /// Pitch evidence belongs to the policy that selected its reader.
    pitch_grid: bool,
    /// The policy update_policy left for the runner's next tick.
    next: Option<Policy>,
    /// Whether the run reads a mic. A run started without one never hears a voice rule. The runner
    /// writes it when it loses the mic or takes one up.
    mic: bool,
    /// Why a run that reads the voice goes on without a mic, from its keys alone (`Ear`).
    mic_missing: Option<String>,
    /// A program's run, which hears the live mic only while the person allows it (`mic_rule`).
    program: bool,
    /// The keys the window says are pressed on screen, and when it last said so. They sound and
    /// play the policy as the synth's own keys do (`pressed`).
    window_keys: Option<(Vec<u8>, Instant)>,
    /// What a push does to the policy running, or `None` for one that has no push.
    push: Option<&'static Push>,
    /// How far the window pushes the mode, over 0 to 1, and when it last said so.
    window_push: Option<(f32, Instant)>,
    /// How far update_policy pushes it, 0 to 1, until it says otherwise.
    agent_push: f32,
    /// The policy running, or left to run next, says a saved sentence.
    phrase: bool,
    /// What the window or update_policy moved of that sentence since the runner's last tick.
    phrase_move: Option<PhraseMove>,
    /// What update_policy moved of the policy's gesture since the runner's last tick; none for a
    /// policy that has no gesture.
    gesture: Option<GestureMove>,
    /// Whether the run reads the hub's synth input. A run started without one never hears a
    /// synth rule.
    synth: bool,
    /// Whether the run has the software vocoder, which lasts as long as the run.
    vocoder: bool,
    /// The runner's loop has stopped: update_policy is refused from here.
    ended: bool,
    /// The run's claim on the engine's restore, set before its loop starts.
    ticket: Option<RestoreTicket>,
    /// Why the runner should stop at its next tick: the window's switch turned off.
    stop: Option<String>,
    /// Why a sentence should fall silent at the next tick and its run end once no key is down.
    rest: Option<String>,
    /// The sentence is silent and its run waits for the keys to come up (`Rest`).
    resting: bool,
    /// `SynthEngineState::sounds_replaced` as the run was armed. A sentence whose patch another
    /// sound has replaced since says nothing that can be understood.
    sounds: u64,
    /// How this synth is tuned for a kept sound, whichever the run comes to play. Worked out once: what
    /// moves the pots or measures them waits until the run is over.
    tuning: PhraseTuning,
    /// The same in words, or why the run puts none in tune.
    tuned: String,
    /// `Policies::played` once the run has begun, so a move is kept with it. The runner writes a swap
    /// in it as it takes it up, with the moves made on it since, so a policy that never played is not
    /// kept.
    played: crate::performance_tools::Played,
}

impl SlotState {
    /// Why the run takes no swap and no move any more, or `None` while it does. Both are asked for
    /// under the slot's lock, where the runner says it is ending, so none is answered as taken and
    /// then dropped.
    fn closed(&self) -> Option<&'static str> {
        if self.ended {
            Some("has stopped")
        } else if self.resting {
            Some("is ending: it is silent, and over once no key is down")
        } else {
            self.rest.as_ref().map(|_| "is ending")
        }
    }

    /// Leave `policy` for the runner's next tick, and say whether it then goes on without a voice it
    /// reads: a run may have started, or lost its mic, under a policy that read none.
    fn swap_in(&mut self, policy: Policy, hub: &AudioHub) {
        let live = hub.input(Role::Mic).filter(|m| m.is_live());
        let barred = live.as_ref().filter(|_| self.program).and_then(|m| mic_rule::let_in(hub, Role::Mic, m).err());
        let waits = policy.needs_voice() && !self.mic && (live.is_none() || barred.is_some());
        let was = self.mic_missing.take();
        self.mic_missing = waits.then(|| barred.or_else(|| was.clone()).unwrap_or_else(|| NO_MIC_OPEN.to_string()));
        // A dial dragged swaps many times a second, and says this once.
        if let Some(why) = self.mic_missing.as_ref().filter(|_| self.mic_missing != was) {
            tracing::warn!("policy {} goes on from its keys alone: {why}", policy.name());
        }
        self.push = policy.push();
        if policy.spec().phrase.is_some() && !self.phrase {
            tracing::info!("policy {}: {} That was found as the run started.", policy.name(), self.tuned);
        }
        // A move made before the swap was for the policy it replaces.
        (self.phrase, self.phrase_move) = (policy.spec().phrase.is_some(), None);
        self.gesture = policy.spec().gesture.as_ref().map(|_| GestureMove::default());
        self.next = Some(policy);
    }

    /// Leave a move of the sentence for the runner's next tick, over any it has not taken yet.
    fn move_phrase(&mut self, by: PhraseMove) {
        if self.next.is_none() {
            self.played.moved(&by);
        }
        self.phrase_move = Some(self.phrase_move.map_or(by, |was| was.then(&by)));
    }
}

/// Why a run has no mic when none was ever open.
const NO_MIC_OPEN: &str = "no mic input is open";

/// Where update_policy leaves a new policy for the runner's next tick.
type Slot = Arc<Mutex<SlotState>>;

fn new_slot(mic: bool, synth: bool) -> Slot {
    Arc::new(Mutex::new(SlotState {
        pitch_grid: false,
        next: None,
        mic,
        mic_missing: None,
        program: false,
        window_keys: None,
        push: None,
        window_push: None,
        agent_push: 0.0,
        phrase: false,
        phrase_move: None,
        gesture: None,
        synth,
        vocoder: false,
        ended: false,
        ticket: None,
        stop: None,
        rest: None,
        resting: false,
        sounds: 0,
        tuning: PhraseTuning::default(),
        tuned: String::new(),
        played: Default::default(),
    }))
}

/// How long the window's keys sound, and its push lasts, after it last named them. It names them at
/// every frame, so this ends only those of a window that has stopped drawing. The front panel's keys are held as long
/// (`front_panel::KEY_HOLD_MS`).
const WINDOW_KEYS_LAST: Duration = Duration::from_millis(1_500);

/// The window's keys in `slot` at `now`; none, and none kept, once they are older than
/// `WINDOW_KEYS_LAST`.
fn keys_in_window(slot: &Slot, now: Instant) -> Vec<u8> {
    let mut s = lock_slot(slot);
    let Some((keys, said)) = &s.window_keys else { return Vec::new() };
    if now.saturating_duration_since(*said) < WINDOW_KEYS_LAST {
        return keys.clone();
    }
    tracing::warn!(?keys, "the window stopped saying which keys are pressed on screen, so they are let go");
    s.window_keys = None;
    Vec::new()
}

/// How far the run in `slot` is pushed at `now`: the window's push while it lasts, else the agent's.
fn push_at(slot: &Slot, now: Instant) -> f32 {
    let mut s = lock_slot(slot);
    match s.window_push {
        Some((push, said)) if now.saturating_duration_since(said) < WINDOW_KEYS_LAST => push,
        Some((push, _)) => {
            tracing::warn!(push, "the window stopped saying how far the mode is pushed, so the push is let go");
            s.window_push = None;
            s.agent_push
        }
        None => s.agent_push,
    }
}

/// Longest a sentence that was stopped stays silent under a key before its run ends anyway. What the
/// window lets wait for the lift waits longer than this.
pub const LIFT_LIMIT: Duration = Duration::from_secs(30);

/// How long cancel_job waits for a policy's run to end by itself. A run hears it at its next tick,
/// and with no key down and no note ringing it is over `NOTES_CLOSE` and a 10-bit return after its volumes
/// have shut. A worker that is stuck holds that up, for `SHUT_LIMIT` at the most.
const HEARS_CANCEL: Duration = Duration::from_millis(1_000);

/// How long after the last key, and after its volumes shut, a silent sentence's run ends at the least. The
/// notes have closed by then at the EM RELEASE of 0.05 the planner gives a sentence and LEFT has in every phrase once it is
/// silent, so they are not heard at the release of the sound that comes back. With a longer release on
/// a panel it is as long as that takes ([`ps3300_core::phrase::release_ms`]): a file, a rule, a switch
/// or a hand on the knob can set one. LEFT's short one closes a key let go before it on a sound that
/// rings as well, and `Runner::left_rings` says when it has.
const NOTES_CLOSE: Duration = Duration::from_millis(120);

/// How long a sentence's patch may take to leave before the log says that the sentence waits for it. On time
/// it is gone in two or three of the worker's ticks.
const PATCH_LATE: Duration = Duration::from_millis(100);

/// A sentence that was stopped or has reached its length. It is silent, and its run waits for the
/// hands: the synth takes the 10-bit return only with no key down, and a key still held would sound
/// the player's own patch the moment it is back.
///
/// It waits for its own shut volumes too. The worker sends the newest value of a control, so with the
/// worker late the player's volumes would take the place of the shut ones before those had left, and open
/// over notes that still close.
struct Rest {
    /// Why it was stopped, or `None` when it reached its length.
    why: Option<String>,
    since: Instant,
    up: Option<Instant>,
    /// When its shut volumes had all left.
    shut: Option<Instant>,
    /// Call stood open at the last look.
    call_open: bool,
    /// Call was opened after this began.
    call_came: bool,
}

impl Rest {
    fn new(why: Option<String>, now: Instant) -> Self {
        tracing::info!("the sentence is silent and its run ends once no key is down: {}", why.as_deref().unwrap_or("it reached its length"));
        Self { why, since: now, up: None, shut: None, call_open: false, call_came: false }
    }

    /// Call as it stands now. Opened over a sentence that ends already it changes nothing of that end, and
    /// the first reason stands. The log says so, and the answer.
    fn call(&mut self, open: bool) {
        if open && !self.call_open {
            tracing::warn!("{CALL_OPENED} while a stopped sentence waits to end: a key still down when it ends can sound on the call");
            self.call_came = true;
        }
        self.call_open = open;
    }

    /// What the answer says of Call beside why the run `stopped`: that it was opened after the sentence was
    /// stopped, or that it silenced the sentence where something else has ended the run since.
    fn call_beside(&self, stopped: Option<&str>) -> Option<String> {
        let named = |why: Option<&str>| why.is_some_and(|w| w.contains(CALL_OPENED));
        let when = if self.call_came {
            "while the stopped sentence waited to end"
        } else if named(self.why.as_deref()) && !named(stopped) {
            "and silenced the sentence before that"
        } else {
            return None;
        };
        Some(format!("{CALL_OPENED} {when}. A key still down when it ended can sound on the call."))
    }

    /// The volumes as the worker has sent them, read after this tick's writes: when they had shut.
    fn volumes(&mut self, left: impl FnOnce(Instant) -> Option<Instant>) {
        self.shut = self.shut.or_else(|| left(self.since));
    }

    /// The hands at `now`, read before this tick's writes.
    fn hands(&mut self, down: bool, now: Instant) {
        self.up = if down { None } else { self.up.or(Some(now)) };
    }

    /// `release` is how long the slowest panel's note takes to close, as the knobs stand now.
    fn over(&self, now: Instant, release: Duration) -> bool {
        let closes = NOTES_CLOSE.max(release);
        match (self.up, self.shut) {
            (Some(up), Some(shut)) if now.saturating_duration_since(up.max(shut)) >= closes => return true,
            (Some(up), None) if now.saturating_duration_since(up) >= SHUT_LIMIT.max(closes) => {
                let ms = SHUT_LIMIT.as_millis();
                tracing::warn!("the volumes had not shut {ms} ms after the sentence was stopped, so its run ends all the same");
                return true;
            }
            _ => {}
        }
        let late = now.saturating_duration_since(self.since) >= LIFT_LIMIT;
        if late {
            let what = if self.up.is_some() { "the last note was still closing" } else { "a key was still down" };
            tracing::warn!("{what} {} s after the sentence was stopped, so its run ends all the same", LIFT_LIMIT.as_secs());
        }
        late
    }
}

/// Compare successive reads in this run only. A complete tap whose key
/// is already up never becomes a belated attack. Distinct physical holds
/// at the same pitch can produce at most one fresh attack per observation.
#[derive(Default)]
struct PhysicalHolds {
    route: u64,
    previous: Vec<(u8, u64)>,
    /// The last press [`Self::after_rest`] saw.
    rested: u64,
}

impl PhysicalHolds {
    /// The press since the last read that found every key up, once.
    fn after_rest(&mut self, seen: &ps3300_midi::KeyboardNotesSeen) -> Option<ps3300_core::phrase::AfterRest> {
        let press = seen.after_rest().filter(|a| a.hold > self.rested)?;
        self.rested = press.hold;
        // With no lift known before it, none is recent.
        let s = |up: Option<Duration>| up.map_or(f64::INFINITY, |up| up.as_secs_f64());
        Some(ps3300_core::phrase::AfterRest { rest_s: s(press.rest), own_s: s(press.own) })
    }

    fn read(&mut self, route: u64, seen: &ps3300_midi::KeyboardNotesSeen, screen: &[u8], played: &[u8]) -> Vec<u8> {
        let mut repeats = Vec::new();
        if self.route != route {
            self.previous.clear();
            self.route = route;
        }
        // pressed() can omit a screen key already sounding on the synth.
        // Exclude both owners on both sides of the observation.
        let exclusive = |k: &u8| !screen.contains(k) && !played.contains(k);
        self.previous.retain(|(k, _)| exclusive(k) && seen.hold_id(*k).is_some());
        for &key in seen.held.iter().filter(|&k| exclusive(k)) {
            let Some(id) = seen.hold_id(key) else { continue };
            if let Some((_, before)) = self.previous.iter_mut().find(|(k, _)| *k == key) {
                if seen.repressed(key, *before) {
                    repeats.push(key);
                }
                *before = id;
            } else {
                self.previous.push((key, id));
            }
        }
        repeats
    }
}

/// The window's keys the run plays: `wanted` on screen, less those the synth's own keyboard
/// (`on_synth`) sounds already. A key the run is `playing` that the synth's keyboard takes up goes on
/// until both let go, since one note-off stops both.
fn pressed(wanted: &[u8], on_synth: &[u8], playing: &[u8]) -> Vec<u8> {
    let goes_on = |k: &&u8| on_synth.contains(k) && !wanted.contains(k);
    let mut keys: Vec<u8> = wanted.iter().copied().filter(|k| playing.contains(k) || !on_synth.contains(k)).collect();
    keys.extend(playing.iter().filter(goes_on));
    keys
}

fn lock_slot(slot: &Slot) -> std::sync::MutexGuard<'_, SlotState> {
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

/// Mark the run over, so update_policy refuses from now on. Returns a policy update_policy left
/// that the runner never took.
fn end_slot(slot: &Slot) -> Option<Policy> {
    let mut s = lock_slot(slot);
    s.ended = true;
    s.next.take()
}

impl Policies {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep `slot` under `id`, unless its run has already ended (and so already tried to remove it).
    fn insert(&self, id: &str, slot: Slot) {
        let mut map = self.lock();
        if !lock_slot(&slot).ended {
            map.insert(id.to_string(), slot);
        }
    }

    fn get(&self, id: &str) -> Option<Slot> {
        self.lock().get(id).cloned()
    }

    /// One run at a time. A dropped job keeps its slot until its thread ends.
    fn kept(&self) -> Option<Slot> {
        self.lock().values().next().cloned()
    }

    /// Forget the slot a finished runner held.
    fn remove(&self, slot: &Slot) {
        self.lock().retain(|_, s| !Arc::ptr_eq(s, slot));
    }

    /// Ask the run `id` to stop at its next tick, for `why`. False when no such run is kept or it
    /// has already stopped.
    fn stop(&self, id: &str, why: &str) -> bool {
        let Some(slot) = self.get(id) else { return false };
        let mut s = lock_slot(&slot);
        if s.ended {
            return false;
        }
        s.stop = Some(why.to_string());
        true
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunPolicyParams {
    /// A factory policy by name: talkbox, match, voice, sing, robot, chirp, chirp_voice, weird or vocoder. Give this or
    /// policy, not both.
    #[serde(default)]
    pub factory: Option<String>,
    /// A policy written out: name, rules (input, smoothing_ms, map, target, hysteresis_steps, max_rate_hz, range, motion, strike),
    /// voice_gate_dbfs and setup. Optional sloppy, key_voice ({} uses held keys for sung_notes during silence),
    /// character (panel, and name chirp, Bright, Low, Bramble or one from learn_character), switches,
    /// mirror_keys, held_notes, sung_notes (voices as panel and semitones above the sung key, none to only listen to
    /// the voice as notes), panel_detune_cents (panel pots in cents from equal temperament during the run)
    /// and phrase (a saved sentence said from the keys: name, and set {pitch, speed, tract, breath_db, character, amount,
    /// say} for how it starts. The policy's own character cannot stand beside it).
    /// Try factory talkbox with dry_run true for an example. Rules, switches and ducks read keys_held, key_lowest,
    /// key_highest and tick-timed gestures. key_held_s measures the newest held key, 0 if none.
    /// key_interval_semitones gives the last two presses' signed step (−127 to 127, initially 0).
    /// key_rate_hz counts presses per second over 2 s in steps of 0.5.
    #[serde(default)]
    #[schemars(with = "Option<PolicySpec>")]
    pub policy: Option<Value>,
    /// Run for 1 to 600 s (default 120). The governor charges the full sound time at start.
    #[serde(default)]
    pub duration_s: Option<f64>,
    /// true: check the policy and return it written out with its plan (outputs, rates, the most CCs per tick).
    /// Nothing plays and no control is taken.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdatePolicyParams {
    /// The running policy's job id, from run_policy.
    pub job_id: String,
    /// A factory policy by name: talkbox, match, voice, sing, robot, chirp, chirp_voice, weird or vocoder. Give this or
    /// policy, not both.
    #[serde(default)]
    pub factory: Option<String>,
    /// The new policy, the same shape run_policy takes. A rule with the same id and input keeps its smoothed
    /// value and last CCs, so the swap moves nothing by itself.
    #[serde(default)]
    #[schemars(with = "Option<PolicySpec>")]
    pub policy: Option<Value>,
    /// How far to turn up what the running factory mode is about, 0 to 1: chirp wilder, weird weirder, vocoder
    /// more voices, robot more metallic, talkbox stronger vowels, sing fuller chord, voice more hiss, match deeper.
    /// Alone it leaves the policy as it is; with factory or policy it goes on the new one. Held until another
    /// push or the run's end, and kept over a swap. The person's own push in the window comes first.
    #[serde(default)]
    pub push: Option<f32>,
    /// Move the saved sentence a policy's phrase section says, or have it say itself. Alone it leaves the policy as
    /// it is. Nothing is laid again and no undo step is made.
    #[serde(default)]
    pub phrase: Option<PhraseMove>,
    /// Move the depth, speed or direction of a policy's gesture while it plays. Alone it leaves the policy as it is.
    #[serde(default)]
    pub gesture: Option<GestureMove>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplayVoiceParams {
    /// Experimental. Follow sung pitch every 5 ms in a custom voice-only replay.
    #[serde(default)]
    pub pitch_grid: bool,
    /// Experimental 48 kHz pitch_grid replay. Confirm some falling chromatic
    /// moves after 10 to 15 ms instead of 20 ms. Off by default.
    #[serde(default)]
    pub pitch_fall: bool,
    /// Experimental pitch_grid replay only. Start aligned reads at least 5 ms
    /// ahead of the MIDI tick in normal operation. Changes the input phase.
    #[serde(default)]
    pub pitch_lead: bool,
    /// 48 kHz vowel-tracking file experiment. All three settings delay
    /// output by two reads (about 20 ms). Requires pitch_grid and note_trace_ms.
    #[serde(default)]
    pub center_entry: Option<center_entry::Entry>,
    /// Give a corpus name such as "sing1b" or a .wav path under corpus/voice, recordings/ or the approved input folder.
    /// Saved microphone takes need read permission. Playback uses the channels' mean at the file's own rate.
    pub file: String,
    /// The factory policy to run: a Stage mode as the window's Stage switch runs it (talkbox, match, voice, sing, robot,
    /// chirp, weird or vocoder), or chirp_voice, which the switch has no position for. Give this or policy.
    #[serde(default)]
    pub factory: Option<String>,
    /// A policy of your own to run instead, as run_policy takes it. It sets its own levels and gate, so
    /// sensitivity_db does not move it.
    #[serde(default)]
    #[schemars(with = "Option<PolicySpec>")]
    pub policy: Option<Value>,
    /// The window's sensitivity, dB, -12 to 12. Default 6, the Stage switch's start value, at which the sing takes
    /// of the corpus were sung.
    #[serde(default)]
    pub sensitivity_db: Option<f32>,
    /// Optional .wav path to save the synth input, the replayed voice and Vocoder's words, cut to end at one
    /// moment, as <name>_synth.wav, <name>_mic.wav and <name>_vocoder.wav. A taken name gets a number; no file
    /// is replaced. A relative path lands under recordings/ in the app data directory; an absolute one must lie
    /// under it or a directory in PS3300_SAVE_DIRS.
    #[serde(default)]
    pub save_wav: Option<String>,
    /// Optional MIDI keys, 48 to 96, at most 16, that the run holds as if on the synth's keyboard: LEFT
    /// plays them, the mode's mirror copies them to its panels, and the key inputs read them as held. For
    /// Talkbox, Match and Voice, which play the keys held, with no one at the synth. Released when the run ends.
    #[serde(default)]
    pub hold_keys: Option<Vec<u8>>,
    /// true: the keys also speak in the take's pauses, as on stage (the policy's key_voice). Default false: the
    /// run reads the take alone.
    #[serde(default)]
    pub keys_speak: Option<bool>,
    /// For a voice-reading policy, optionally select a position in milliseconds. Include the next 500 ms of replay input sample
    /// positions, pitch and note decisions, and MIDI worker receipts in the final job report. Also indexes
    /// the first 128 note-on decisions across the replay and records up to 256 note events outside the window.
    /// Check the drop counts and dispatch receipts. A decision alone does not establish delivery.
    /// Starts inside the file. Omit for no trace. Does not save audio or change what plays.
    #[serde(default)]
    pub note_trace_ms: Option<u32>,
    /// With note_trace_ms, also inspect 500 ms starting at this offset inside the file.
    /// Reports reader trim, room and voice references, RIGHT mixer decisions and actual
    /// port messages separately. Adds no sound. Omit for no attack trace.
    #[serde(default)]
    pub attack_trace_ms: Option<u32>,
}

/// The mouth a policy gives the software vocoder.
fn shape_of(policy: &Policy) -> Shape {
    let v = policy.spec().vocoder_voice.unwrap_or_default();
    Shape { formant: v.formant, consonants: v.consonants, smear_ms: v.smear_ms, like: v.like.map(|l| (l.tone.0, f32::from(l.pct) / 100.0)) }
}

/// How Sing's chords move and their key, and the character Chirp's keys perform as it is saved,
/// from the settings that run.
fn singing(server: &Ps3300McpServer) -> Singing {
    crate::settings_tools::home_of(server.engine()).map(|h| Singing::from(&h.running())).unwrap_or_default()
}

/// `singing` for the factory `name`: for one that performs a character (chirp and chirp_voice,
/// `policy::factory_casts`), its character as Chirp plays it (`character_tools::cast_for_chirp`),
/// with a warning in the log when the one saved is gone and chirp stands in. Any other factory
/// performs no character and reads no file.
fn cast_for(name: &str, singing: Singing, characters: Option<&ps3300_core::learned::Store>) -> Singing {
    let name = name.trim();
    if !policy::factory_casts(name) {
        return singing;
    }
    let saved = singing.character.clone();
    let (singing, why) = crate::character_tools::cast_for_chirp(singing, characters);
    if let Some(why) = why {
        tracing::warn!("factory {name}: stage_character {saved:?} is not played: {why}");
    }
    singing
}

/// The policy a call names, checked; a factory sing plays its chords as `singing` says, and a
/// factory chirp or chirp_voice performs `singing`'s character. A character kept in `files`
/// (learn_character's), named by a policy written out or by the stage_character setting, has its
/// file read here, and so has a saved sentence. The caller logs a refusal, under its own tool's
/// name, and answers it.
fn policy_of(factory: Option<&str>, policy: Option<&Value>, singing: impl Into<Singing>, files: Files) -> Result<Policy, String> {
    match (factory, policy) {
        (Some(name), None) => match policy::factory(name, cast_for(name, singing.into(), files.characters)) {
            Some(spec) => Policy::with_files(spec, files),
            None => Err(format!("no factory policy {name:?}; the factory has {}", policy::FACTORY.join(", "))),
        },
        (None, Some(v)) => Policy::from_json_with_files(v, files),
        _ => Err("give factory or policy: exactly one of them".into()),
    }
}

/// Why a move of the saved sentence is refused by a run that says none.
const NO_PHRASE: &str = "this policy says no saved sentence, so it has none to move. A policy with a phrase section has one";

/// Why a running sentence is swapped for another sentence only. The runner does not hold the values
/// from before the run: the engine's restore record does, and it gives them back as the run ends. So
/// what the sentence set stays under the policy that comes next, its patch and the volumes it shut
/// between two words among them.
const SENTENCE_STAYS: &str = "a saved sentence plays on a patch of its own, which goes back only as its run ends, so another policy \
    would play on what the sentence left, with its panels shut. Cancel the job and start a new run_policy, or swap to another sentence";

/// What ends a sentence whose patch is gone from the synth.
const ANOTHER_SOUND: &str = "another sound took the place of the sentence's patch (a preset, a program picked on the synth, Undo, \
    Redo or the XY pad), and its words are only words on that patch";

/// Why no saved sentence starts before the synth's edit buffer is read. It writes nearly every
/// control, and those that were set by hand go back only at 7 bits without it.
const NO_EDIT_BUFFER_FOR_A_PHRASE: &str = "a saved sentence replaces the whole sound and puts it back afterwards, and the synth has not \
    sent its edit buffer yet, so the way back would not be exact. It is read when the synth connects. Reconnect the synth and try again";

/// Why a push of a policy called `name` is refused.
fn no_push(name: &str) -> String {
    let modes: Vec<&str> = policy::FACTORY.into_iter().filter(|m| ps3300_core::push::of(m).is_some()).collect();
    format!("{name} has no push: it goes by the policy's name, and these have one: {}", modes.join(", "))
}

/// Nearest rank in a nonempty sample, shared by live selection and the final report.
fn quantile_rank(len: usize, q: f64) -> usize {
    let last = len - 1;
    ((last as f64 * q).round() as usize).min(last)
}

fn tenth_ms(ms: f64) -> f64 {
    (ms * 10.0).round() / 10.0
}

fn quantile(sorted: &[f64], q: f64) -> Option<f64> {
    (!sorted.is_empty()).then(|| tenth_ms(sorted[quantile_rank(sorted.len(), q)]))
}

/// Lag of each live reading's window centre behind the newest sample, ms: level, pitch,
/// formants, spectrum (band levels, the HF centroid).
type Lags = (f32, f32, f32, f32);

/// The slowest way a voice or the synth's own output reaches a rule's or a switch's output before
/// the pipeline: the analysis lag of its input plus its smoothing time constant, ms, with the
/// input and smoothing. A formant or a pitch is read only once the pitch window finds a voice, so
/// either waits for the longer of the pitch and formant lags; the unvoiced reading needs the pitch
/// and the spectrum. None when nothing reads the voice or the synth, or nothing is read.
/// Inputs that shape a sound already sounding rather than bring it in (`SHAPING`) are left out
/// while another path remains: the talkbox's breath glides over 150 ms by design, and its
/// formants and level, 33 ms, are what the voice waits for.
fn slowest_voice_path(lags: Option<Lags>, policy: &Policy) -> Option<(f64, policy::PolicyInput, f64)> {
    let paths = voice_paths(lags, policy);
    let onset = paths.iter().copied().filter(|p| !SHAPING.contains(&p.1)).max_by(|a, b| a.0.total_cmp(&b.0));
    onset.or_else(|| paths.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)))
}

/// The voice inputs that shape a note already sounding: the breath, and every input read from
/// the sung notes, which come an onset after the voice at the earliest.
const SHAPING: [policy::PolicyInput; 20] = {
    use policy::PolicyInput as I;
    [
        I::VoiceAirDb,
        I::VoicePitchOffCents,
        I::VoiceNoteMs,
        I::VoiceAttackMs,
        I::VoiceLevelLineDbfs,
        I::VoiceVibratoCents,
        I::VoiceStraightMs,
        I::VoiceWobbleCents,
        I::VoiceTempoBpm,
        I::VoiceGapMs,
        I::VoiceRingMs,
        I::VoiceLevelHeldDbfs,
        I::VoiceLevelHeldOwnDb,
        I::VoiceLevelLineOwnDb,
        I::VoiceSungNote,
        I::VoiceSungRegister,
        I::VoiceBrightDb,
        I::VoiceBreathiness,
        I::VoiceHead,
        I::VoiceFry,
    ]
};

/// Each voice or synth input the policy reads, once, with its slowest way to an output as
/// `slowest_voice_path` counts it, in the order the policy first reads it. Empty when nothing
/// reads the voice or the synth, or nothing is read. A synth input's reader is the same analysis
/// over the hub's synth input, so it carries the same lags.
fn voice_paths(lags: Option<Lags>, policy: &Policy) -> Vec<(f64, policy::PolicyInput, f64)> {
    use policy::PolicyInput as I;
    let Some((level, pitch, formants, spectrum)) = lags.map(|(a, b, c, d)| (f64::from(a), f64::from(b), f64::from(c), f64::from(d))) else {
        return Vec::new();
    };
    let mut paths: Vec<(f64, I, f64)> = Vec::new();
    let rules = policy.voice_rules().into_iter().chain(policy.synth_rules());
    for (input, smoothing) in rules {
        let lag = match input {
            I::VoiceLevelDbfs | I::VoiceLevelOwnDb => level,
            I::VoicePitchMidi
            | I::VoicePitchHz
            | I::VoicePitchOffCents
            | I::VoiceChordOffCents
            | I::VoiceVibratoCents
            | I::VoiceStraightMs
            | I::VoiceWobbleCents
            | I::VoiceSungNote
            | I::VoiceSungRegister => pitch,
            I::VoiceBandDbfs | I::VoiceBandOwnDb | I::VoiceHfCentroidHz | I::VoiceHfBalanceDb | I::VoiceConsonantDbfs | I::VoiceConsonantOwnDb => spectrum,
            I::VoiceVowelBalanceDb | I::VoiceVowelPosition | I::VoiceUnvoiced | I::VoiceAirDb | I::VoiceBrightDb
            | I::VoiceBreathiness | I::VoiceHead | I::VoiceFry | I::VoiceAttackMs => pitch.max(spectrum),
            I::SynthLevelDbfs => level,
            I::SynthPitchMidi | I::SynthPitchHz => pitch,
            I::SynthBandDbfs | I::SynthHfCentroidHz => spectrum,
            _ => pitch.max(formants),
        };
        let path = (lag + smoothing, input, smoothing);
        match paths.iter_mut().find(|p| p.1 == input) {
            Some(p) if p.0 < path.0 => *p = path,
            Some(_) => {}
            None => paths.push(path),
        }
    }
    paths
}

/// The live pitch's first reading after a sung onset, ms: the largest 90th percentile by take over
/// the voiced onsets of the SM7dB takes v1, paired_A, paired_C2 and paired_D of 2026-12-11 (32
/// onsets; 3 to 8 ms by take, medians -2 to 5), replayed through `LiveVoice` 10 ms tick by tick at 192 kHz,
/// from the onset as a 25 ms YIN window first finds it periodic (reference/measured-response.md,
/// Sing mode).
pub const SING_FIRST_PITCH_MS: f64 = 8.0;

/// The sung notes' path from a sung onset to the note-on leaving the runner, ms: the pitch's first
/// reading (`SING_FIRST_PITCH_MS`) and the onset time the pitch must hold still. None when the
/// policy plays no sung notes or no mic is read.
fn sing_path(lags: Option<Lags>, policy: &Policy) -> Option<(f64, f64)> {
    lags?;
    policy.sung_onset_ms().map(|onset| (SING_FIRST_PITCH_MS + onset, onset))
}

/// Voice to synth, ms, rounded to 0.1: a voice path (analysis lag and smoothing) + a pipeline
/// time + the synth's note-on response.
fn estimate_ms(pipeline_ms: f64, path_ms: f64) -> f64 {
    ((pipeline_ms + path_ms + SYNTH_RESPONSE_MS) * 10.0).round() / 10.0
}

/// Pipeline latencies, input sample (the mic's, or the synth input's when only that is read) to
/// CC sent, and what sits on top of them.
#[derive(Debug, Default)]
struct Latency {
    samples: Vec<f64>,
    /// Scratch for live percentiles. Partitioning the ring itself would evict the wrong samples.
    scratch: Vec<f64>,
    /// The part of it each CC waited, written, for the MIDI worker to send it.
    waits: Vec<f64>,
    /// Where the next of each goes once it is full: over the oldest.
    oldest: [usize; 2],
    /// Lag of the analysis windows' centres behind the newest sample, ms: level, pitch, formants,
    /// spectrum.
    lags: Option<Lags>,
    /// The running policy's slowest voice path, from `slowest_voice_path`.
    path: Option<(f64, policy::PolicyInput, f64)>,
    /// Each voice input's path, from `voice_paths`.
    paths: Vec<(f64, policy::PolicyInput, f64)>,
    /// The sung notes' path and onset time, from `sing_path`.
    sing: Option<(f64, f64)>,
}

impl Latency {
    fn for_run(lags: Option<Lags>) -> Self {
        Self {
            samples: Vec::with_capacity(MAX_LATENCY_SAMPLES),
            waits: Vec::with_capacity(MAX_LATENCY_SAMPLES),
            scratch: Vec::with_capacity(MAX_LATENCY_SAMPLES),
            lags,
            ..Default::default()
        }
    }

    /// A CC left `from_sample` ms after its input sample arrived, if it came from one, and
    /// `from_write` ms after the run wrote it.
    fn push(&mut self, from_sample: Option<f64>, from_write: f64) {
        let [s, w] = &mut self.oldest;
        for (kept, oldest, ms) in [(&mut self.samples, s, from_sample), (&mut self.waits, w, Some(from_write))] {
            let Some(ms) = ms else { continue };
            if kept.len() < MAX_LATENCY_SAMPLES {
                kept.push(ms);
            } else {
                kept[*oldest] = ms;
                *oldest = (*oldest + 1) % MAX_LATENCY_SAMPLES;
            }
        }
    }

    /// Stage and the job share one snapshot. Only the upper partition can contain
    /// the 95th percentile unless both ranks are the same.
    fn live_quantiles(&mut self, mut compare: impl FnMut(&f64, &f64) -> std::cmp::Ordering) -> (Option<f64>, Option<f64>) {
        let n = self.samples.len();
        if n == 0 {
            return (None, None);
        }
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.samples);
        let mid = quantile_rank(n, 0.5);
        let high = quantile_rank(n, 0.95);
        let (_, median, above) = self.scratch.select_nth_unstable_by(mid, &mut compare);
        let p95 = if high == mid { *median } else { *above.select_nth_unstable_by(high - mid - 1, compare).1 };
        (Some(tenth_ms(*median)), Some(tenth_ms(p95)))
    }

    /// The voice-to-synth estimate: a voice path + median pipeline + the
    /// synth's note-on response. The path is the sung notes' where the policy plays them, since
    /// that is the delay a singer hears and a slow swell beside it is meant; else the slowest
    /// rule's (analysis lag and smoothing).
    fn estimate(&self, median: Option<f64>) -> Option<f64> {
        let path = self.sing.map(|p| p.0).or(self.path.map(|p| p.0));
        median.zip(path).map(|(m, p)| estimate_ms(m, p))
    }

    /// Point the estimates at `policy`'s voice paths.
    fn follow(&mut self, policy: &Policy) {
        self.path = slowest_voice_path(self.lags, policy);
        self.paths = voice_paths(self.lags, policy);
        self.sing = sing_path(self.lags, policy);
    }

    /// What the window's Stage Mode shows of the run so far. The sentence is not in it: [`phrase_now`]
    /// says where that stands.
    fn stage(
        &mut self,
        runner: &Runner,
        started_ms: u64,
        duration: Option<Duration>,
        from_window: bool,
        echo: Option<EchoStatus>,
        panels_off: Option<String>,
    ) -> PolicyStatus {
        let (median, p95) = self.live_quantiles(f64::total_cmp);
        PolicyStatus {
            guard_job: None,
            name: runner.policy().name().to_string(),
            started_ms,
            duration_ms: duration.map(|d| d.as_millis() as u64),
            pipeline_median_ms: median,
            pipeline_p95_ms: p95,
            latency_samples: self.samples.len(),
            estimate_voice_to_synth_ms: self.estimate(median),
            ccs_sent: runner.sends(),
            from_window,
            echo,
            sing_key_found: runner.found_key().map(|(k, _)| k.label()),
            sing_beat: runner.sung_beat(),
            voice_trim_db: runner.knows_the_voice().then(|| runner.trim_db()),
            voice_over_gate_db: None,
            voice_spread: runner.live_spread(),
            keys_wait_for_voice: runner.policy().keys_wait_for_voice(),
            panels_off,
            phrase: None,
        }
    }

    fn json(&self) -> Value {
        let mut s = self.samples.clone();
        s.sort_by(f64::total_cmp);
        let median = quantile(&s, 0.5);
        let estimate = self.estimate(median);
        let mut waits = self.waits.clone();
        waits.sort_by(f64::total_cmp);
        json!({
            "wait_to_send": {
                "what": "the part of the pipeline from the run writing a CC to the MIDI worker sending it",
                "median_ms": quantile(&waits, 0.5),
                "p95_ms": quantile(&waits, 0.95),
            },
            "pipeline": {
                "what": "from the arrival of the newest input sample a tick read (the hub's callback clock) to the moment the \
                         worker's flush sent each CC that tick wrote; the input is the mic when the policy reads it, else the \
                         synth's own output",
                "samples": s.len(),
                "median_ms": median,
                "p95_ms": quantile(&s, 0.95),
                "max_ms": quantile(&s, 1.0),
            },
            "analysis_lag_ms": self.lags.map(|(level, pitch, formants, spectrum)| json!({
                "what": "how far before the newest input sample each reading's window is centred; the reader is the same analysis \
                    over the mic when the policy reads it, else over the synth's own output",
                "level": level, "pitch": pitch, "formants": formants, "spectrum": spectrum,
            })),
            "slowest_voice_rule": self.path.map(|(ms, input, smoothing)| json!({
                "input": input, "analysis_lag_plus_smoothing_ms": (ms * 10.0).round() / 10.0, "smoothing_ms": smoothing,
            })),
            "voice_paths": self.paths.iter().map(|&(ms, input, smoothing)| json!({
                "input": input,
                "analysis_lag_plus_smoothing_ms": (ms * 10.0).round() / 10.0,
                "smoothing_ms": smoothing,
                "estimate_voice_to_synth_ms": median.map(|m| estimate_ms(m, ms)),
            })).chain(self.sing.map(|(ms, onset)| json!({
                "input": "sung_notes",
                "first_pitch_ms": SING_FIRST_PITCH_MS,
                "onset_ms": onset,
                "path_ms": (ms * 10.0).round() / 10.0,
                "what": "a sung onset to the chord's note-on: the live pitch's first reading after the onset (the \
                    largest 90th percentile by take on the SM7dB takes of 2026-12-11) and the onset time the pitch must \
                    hold still. The note's own attack (em_attack) comes after the synth's response",
                "estimate_voice_to_synth_ms": median.map(|m| estimate_ms(m, ms)),
            }))).collect::<Vec<_>>(),
            "synth_response_ms": SYNTH_RESPONSE_MS,
            "synth_response_source": "reference/measured-response.md, spike f: MIDI note-on to audio onset, mean of 20 notes; \
                an upper bound, since it includes the audio input's own delay. A CC's time to change the sound was not measured",
            "estimate_voice_to_synth_ms": estimate,
            "estimate_is": "the slowest voice rule's analysis lag (a formant or pitch waits for the pitch window) plus its \
                smoothing time constant + median pipeline + the synth's note-on response. It leaves out the mic's own input \
                delay and the extra reading median_follow takes on a sustained vowel change. The note-on figure stands \
                in for a CC's response, which was never measured. An estimate to check \
                on hardware, not a measurement of the whole path",
            "budget_ms": LATENCY_BUDGET_MS,
        })
    }
}

/// Everything the job thread needs.
struct PolicyRun {
    job: Ps3300McpServer,
    guarded_route: Option<u64>,
    /// The exact returns left out before this run (`Engine::policy_return`), so its report can say
    /// whether its own was.
    returns_skipped: u64,
    policy: Policy,
    /// `None` for a mode started in the window: it runs until it is stopped.
    duration: Option<Duration>,
    mic: Option<Arc<HubInput>>,
    /// The hub's synth input when the policy reads the synth's own output, else `None`.
    synth: Option<Arc<HubInput>>,
    permits: Permits,
    panics: u64,
    /// When the run was made, before its level guard is armed: a guard trip at or after it is
    /// this run's, though the loop may start later on a busy machine.
    made_ms: u64,
    slot: Slot,
    live: Arc<Mutex<Value>>,
    /// The runner starts its loop once run_policy has applied the setup and kept the slot, with
    /// the run's restore ticket. A launch that is refused drops the sender with the job, and
    /// nothing runs.
    go: std::sync::mpsc::Receiver<RestoreTicket>,
    /// Started from the window's Stage switch.
    from_window: bool,
    /// Release the replay feeder only when the runner is ready to read the take.
    replay_feed: Option<ReplayFeed>,
    center_entry: Option<center_entry::Entry>,
    pitch_grid: bool,
    pitch_fall: bool,
    pitch_lead: bool,
    note_trace: Option<note_trace::Trace>,
    attack_trace: Option<attack_trace::Trace>,
    /// A replay's hold_keys, kept here because the job takes `replay` before the loop starts.
    hold_keys: Vec<u8>,
}

/// What a run leaves to end once its loop has stopped. The runner's thread holds it, so it is ended
/// when the job's call was dropped while the loop still ran. Dropped before the thread began, there
/// is nothing to save or report: the drop puts back what a setup moved, gives the mic back and
/// stops the vocoder.
struct RunEnd {
    job: Ps3300McpServer,
    /// Follows the worker through unwind and restoration even if the window closes.
    instrument: Option<ps3300_audio::call::PrivateInstrument>,
    slot: Slot,
    /// A replay_voice run's swapped mic and what to save. Dropping it gives the mic back.
    replay: Option<Replay>,
    /// The software vocoder of a policy that asks for one: it sounds until the run or its job's
    /// call ends, or this is dropped before the run began.
    vocoder: Option<RunVocoder>,
    over: bool,
}

impl RunEnd {
    /// End the run, once. Returns what the report says of a replay. Waits for its files.
    fn end_run(&mut self) -> Option<Value> {
        self.over = true;
        let words = self.vocoder.take().and_then(|v| v.take_words());
        let ticket = self.put_back();
        let replay = self.replay.take()?;
        ticket.map(|_| replay.finish(self.job.hub(), words))
    }

    /// Close the way in for update_policy, put the run's fields and the mic back, and let the next
    /// run in: its slot is kept until then (`run_still_lives`). Returns the run's ticket.
    fn put_back(&mut self) -> Option<RestoreTicket> {
        // Already ended unless the loop panicked, and then before its own guard was made.
        end_slot(&self.slot);
        let ticket = lock_slot(&self.slot).ticket;
        if let Some(ticket) = ticket {
            self.job.engine().finish_restore(ticket);
        }
        if let Some(r) = &mut self.replay {
            r.swap.give_back();
        }
        self.instrument.take();
        let (loaded, sounds) = self.job.engine().read(|s| (s.sounds_loaded, s.sounds_replaced()));
        let pots = self.job.pots_now();
        {
            let slot = lock_slot(&self.slot);
            // The sound that ended a sentence is not one the sentence played.
            if slot.phrase && slot.sounds != sounds { slot.played.forget() } else { slot.played.over(loaded, pots) }
        }
        self.job.policies().remove(&self.slot);
        ticket
    }
}

impl Drop for RunEnd {
    fn drop(&mut self) {
        if !self.over {
            self.put_back();
        }
    }
}

/// Clears the engine's running-policy status when dropped, and puts the run's fields back and
/// releases its notes if the loop did not get to (a panic on the runner's thread).
struct ClearStage(Arc<Engine>, RestoreTicket);

impl Drop for ClearStage {
    fn drop(&mut self) {
        self.0.finish_restore(self.1);
        self.0.set_policy_status(None);
    }
}

/// Longest the report waits for the 10-bit return. The MIDI worker settles it at the end of the
/// restore's own writes, at most ten of its ticks after them.
const SETTLES: Duration = Duration::from_millis(400);

/// How the values the synth held between two MIDI steps came back, for the report: whether the run's
/// exact return went out, was left out, or cannot be told. `route` and `skipped` are the connection
/// and the returns left out as the run began. Call it once the run's restore is done.
fn between_steps(engine: &Engine, route: u64, skipped: u64) -> (&'static str, &'static str) {
    let since = Instant::now();
    while engine.policy_return().0 && since.elapsed() < SETTLES {
        std::thread::sleep(Duration::from_millis(2));
    }
    let (pending, now) = engine.policy_return();
    if now != skipped {
        ("rounded", ", at the nearest of MIDI's 128 steps. What the synth held between two steps was rounded, by at most 4 of its 1023 \
            parts, because a PANIC, a key still down, a knob turned during the run or another player came before the exact return")
    } else if pending || !engine.has_edit_buffer() || engine.route_generation() != route {
        ("not known", ", at the nearest of MIDI's 128 steps at least. Whether what the synth held between two steps came back is not \
            known: it answered too late, or not at all")
    } else {
        ("exact", ", what the synth held between two MIDI steps included")
    }
}

/// What the run put back as it stopped, for the report.
fn restored_json(restored: Option<(RestoreOutcome, Option<&'static str>)>) -> Value {
    let Some((out, by)) = restored else { return Value::Null };
    json!({
        "when": by.map_or_else(|| "as the run stopped".to_string(), |why| format!("on {why}")),
        "put_back": out.put_back.iter().map(|(f, left, was)| json!({ "field": f, "left_at_cc": left, "put_back_cc": was })).collect::<Vec<_>>(),
        "kept": out.kept.iter().map(|(f, now)| json!({ "field": f, "cc": now, "why": "moved by someone else since the run wrote it" })).collect::<Vec<_>>(),
        "notes_released": out.notes_released.iter().map(|(p, n)| json!({ "panel": p, "note": n })).collect::<Vec<_>>(),
        "pots_put_back_10_bit": out.pots_put_back,
        "pots_kept": out.pots_kept.iter().map(|p| json!({ "panel": p, "why": "the synth's pots were no longer the ones the run left" })).collect::<Vec<_>>(),
    })
}

/// Put one live reading of the mic and its band levels into a tick's inputs.
fn voice_inputs(f: &LiveVoiceFrame, bands: Vec<f32>, inputs: &mut PolicyInputs) {
    inputs.level_dbfs = Some(f.level_dbfs);
    inputs.pitch_midi = f.midi;
    (inputs.f1_hz, inputs.f2_hz, inputs.f3_hz) = (f.f1_hz, f.f2_hz, f.f3_hz);
    inputs.band_dbfs = bands;
    inputs.unvoiced = Some(if f.unvoiced { 1.0 } else { 0.0 });
    inputs.hf_centroid_hz = f.hf_centroid_hz;
    inputs.hf_balance_db = f.hf_balance_db;
    inputs.upper_peak_hz = f.upper_peak_hz;
    inputs.vowel_balance_db = f.vowel_balance_db;
    inputs.consonant_dbfs = Some(f.consonant_dbfs);
    inputs.burst_dbfs = Some(f.burst_dbfs);
    inputs.hf_share = f.hf_share;
    inputs.air_db = f.air_db;
    inputs.cpp_db = f.cpp_db;
    (inputs.tilt_db, inputs.h1_a1_db) = (f.tilt_db, f.h1_a1_db);
    inputs.pulse_ms = f.pulse_ms;
    inputs.envelope_db = f.envelope_db;
    inputs.under_gate_midi = f.under_gate_midi;
}

/// Whether the synth may be in what the mic hears now, so that the run learns no voice from it:
/// the synth has sounded within `SYNTH_TAIL` and the canceller has not found it at least
/// `LEAK_UNDER_VOICE_DB` under the voice. With no synth input to listen to, the synth counts as
/// sounding while the run or the keyboard holds a note.
#[derive(Default)]
struct SynthInMic {
    sounded: Option<Instant>,
    buf: Vec<f32>,
}

/// The synth's output over this is sounding, dBFS. Its patches at rest read -87 (2026-12-18).
const SYNTH_SOUNDS_DBFS: f32 = -65.0;
/// How long the room holds the synth after its output falls quiet.
const SYNTH_TAIL: Duration = Duration::from_millis(policy::LEAK_TAIL_MS);
const LEAK_UNDER_VOICE_DB: f32 = -15.0;

impl SynthInMic {
    fn read(&mut self, now: Instant, synth: Option<&Arc<HubInput>>, playing: bool, echo: Option<EchoStatus>) -> bool {
        let sounding = match synth.filter(|s| s.is_live()) {
            Some(synth) => {
                let (w, n) = (synth.written(), u64::from(synth.sample_rate) / 50);
                self.buf.clear();
                if w >= n && synth.read_into(w - n, w, &mut self.buf).is_ok() {
                    let ms = self.buf.iter().map(|v| v * v).sum::<f32>() / n as f32;
                    10.0 * ms.max(1e-12).log10() > SYNTH_SOUNDS_DBFS
                } else {
                    playing
                }
            }
            None => playing,
        };
        if sounding {
            self.sounded = Some(now);
        }
        let tail = self.sounded.is_some_and(|t| now.saturating_duration_since(t) < SYNTH_TAIL);
        tail && echo.is_none_or(|e| e.against_voice_db > LEAK_UNDER_VOICE_DB)
    }
}

/// Put one live reading of the synth's own output and its band levels into a tick's inputs. The
/// same analysis runs on it as on the mic, but the synth has no formants and no articulation: no
/// f1 to f3, no unvoiced flag and no consonant level is written, since those describe a voice,
/// not a synth.
fn synth_inputs(f: &LiveVoiceFrame, bands: Vec<f32>, inputs: &mut PolicyInputs) {
    inputs.synth_level_dbfs = Some(f.level_dbfs);
    inputs.synth_pitch_midi = f.midi;
    inputs.synth_band_dbfs = bands;
    inputs.synth_hf_centroid_hz = f.hf_centroid_hz;
}

/// A CC written and waiting to be seen leaving: target, cc, value, when written, when its newest
/// mic sample arrived if it came from one.
type Waiting = (CcTarget, u8, u8, Instant, Option<Instant>);

/// The run's place in time against the MIDI worker's. Both tick every 10 ms, and the worker sends
/// only at its own tick, so a run that kept the phase it started at waited a fixed 0 to 10 ms for
/// every CC, a different wait at each start. The run ticks instead a lead before each place on the
/// worker's grid: its slowest recent tick, from its actual start to its write, and a margin.
struct Pace {
    next: Instant,
    slowest: Duration,
    // An opt-in floor from the first alignment. Never feed this back
    // into the observed work, or into default or live-session pacing.
    lead_floor: Duration,
    // Worker lead that placed the current deadline. Unknown until the
    // first alignment, and lost whenever the worker grid is unavailable.
    aligned_lead: Option<Duration>,
}

#[derive(Clone, Copy)]
struct ReadStep {
    alignment: u32,
    spacing: u32,
    reserved: u32,
}

impl ReadStep {
    fn skipped(self) -> u32 {
        self.alignment.saturating_add(self.spacing).saturating_add(self.reserved)
    }
}

/// What the run leaves between its slowest recent write and the worker's tick.
const LEAD_MARGIN: Duration = Duration::from_millis(1);
/// The longest a tick is given before the worker's: one slower than this misses it.
const LEAD_MAX: Duration = Duration::from_millis(7);

impl Pace {
    fn new(next: Instant, slowest: Duration) -> Self {
        Self { next, slowest, lead_floor: Duration::ZERO, aligned_lead: None }
    }

    fn lead(&self) -> Duration {
        (self.slowest + LEAD_MARGIN).max(self.lead_floor).min(LEAD_MAX)
    }

    /// Give more lead to slow work. A late wake already shortens the gap
    /// before the next read. Counting it again here can skip a usable turn.
    fn worked(&mut self, began: Instant, wrote: Instant) {
        self.slowest = self.slowest.mul_f32(0.99).max(wrote.saturating_duration_since(began));
    }

    /// Keep the worker phase, even after a late wake. The current read already
    /// used the newest audio. Skip old places instead of immediately reading
    /// it again. A normal step can already be half a tick as the lead changes.
    /// Measure from the start so a slow analysis itself adds no extra wait.
    fn step(&mut self, grid: Option<Instant>, began: Instant) -> ReadStep {
        self.next += tick();
        let mut alignment = 0;
        if let Some(grid) = grid {
            let lead = self.lead();
            let target = nearest_on_grid(self.next + lead, grid);
            // A sudden lead increase can select the worker tick *after*
            // the expected one before the spacing check even runs. The
            // lead range is shorter than one tick. Count only an exact
            // extra grid place, never a first alignment or a new phase.
            if self.aligned_lead.is_some_and(|prior| target == self.next + prior + tick()) {
                alignment = 1;
            }
            self.next = target - lead;
            self.aligned_lead = Some(lead);
        } else {
            self.aligned_lead = None;
        }
        let gap = (began + tick() / 2).saturating_duration_since(self.next);
        let spacing = u32::try_from(gap.as_nanos().div_ceil(tick().as_nanos())).unwrap_or(u32::MAX);
        self.next += tick() * spacing;
        ReadStep { alignment, spacing, reserved: 0 }
    }

    /// A late write can still be waiting for the next worker tick. Do
    /// not use the floor to gain a read that could replace that write.
    /// Keep the extra grid place if the work forecast alone would have
    /// forced it. Count the realignment, even with no notes on this read.
    fn protect_late_replay(&mut self, step: &mut ReadStep, prior: Option<Duration>, previous_work: Duration,
                           [due, began, wrote]: [Instant; 3], idle: bool) {
        let (Some(prior), Some(lead)) = (prior, self.aligned_lead) else { return };
        let target = due + prior;
        if self.lead_floor.is_zero() || step.skipped() != 0 || wrote < target
            || self.next + lead != target + tick()
        {
            return;
        }
        let old = (previous_work + LEAD_MARGIN).min(LEAD_MAX);
        let forecast = (self.slowest + LEAD_MARGIN).min(LEAD_MAX);
        // Idle reads may already borrow half a margin. Keep those
        // available when bookkeeping left time before the next read.
        let borrow = if idle { LEAD_MARGIN / 2 } else { Duration::ZERO };
        if began + forecast > due + old + tick() / 2 + borrow {
            self.next += tick();
            step.alignment = 1;
        }
    }

    /// After spacing and expired work, leave a worker tick strictly after
    /// this CC write before another read can replace it. At a boundary the
    /// worker may already have drained. Only compare on a continuous grid.
    fn reserve_replay_write(&mut self, step: &mut ReadStep, passed: u32, prior: Option<Duration>, due: Instant, wrote: Instant) {
        let (Some(prior), Some(lead)) = (prior, self.aligned_lead) else { return };
        let next_target = self.next + lead;
        if self.lead_floor.is_zero() || next_target != due + prior + tick() + tick() * step.skipped() + tick() * passed
            || wrote < next_target - tick()
        {
            return;
        }
        // advance_past_work left the next read less than a tick behind
        // the finish. Even over many periods at most two places remain.
        step.reserved = if wrote < next_target { 1 } else { 2 };
        self.next += tick() * step.reserved;
    }

    /// An isolated missed place can put the next two-frame CENTER output at
    /// its three-tick expiry. Read up to two margins earlier for this turn
    /// only. Keep the same target, including any reserved CC flush, and all
    /// skip accounting. The pre-write elapsed time check still decides.
    fn protect_buffered_age(&mut self, step: ReadStep, prior: Option<Duration>,
                            [due, began, after, decided]: [Instant; 4]) -> bool {
        let (Some(prior), Some(lead)) = (prior, self.aligned_lead) else { return false };
        let target = self.next + lead;
        if step.skipped() != 1 || step.alignment != 0 || target != due + prior + tick() * 2
            || began < due + LEAD_MARGIN * 2 || after + LEAD_MARGIN > target - tick()
            || self.next < decided + tick() * 3 - LEAD_MARGIN
        {
            return false;
        }
        // Leave two microseconds for independent truncation in phase receipts.
        let earliest = began + tick() / 2 + tick() * step.reserved + Duration::from_micros(2);
        let gain = (LEAD_MARGIN * 2).min(LEAD_MAX.saturating_sub(lead))
            .min(self.next.saturating_duration_since(earliest));
        if gain < LEAD_MARGIN / 2 || self.next - gain >= decided + tick() * 3 {
            return false;
        }
        self.next -= gain;
        self.aligned_lead = Some(lead + gain);
        true
    }

    /// Defer one idle pitch-grid replay read to preserve half-tick spacing.
    /// Only borrow from the margin for this turn. The full forecast still
    /// drives the next step. Call only with no writes or pending controls.
    fn retain_idle_read(&mut self, step: &mut ReadStep, prior: Option<Duration>, [due, began, after]: [Instant; 3]) -> bool {
        let (Some(prior), Some(lead)) = (prior, self.aligned_lead) else { return false };
        let earliest = began + tick() / 2;
        // If the wake alone cost a turn, normally require a falling lead.
        // For light work the 1 ms floor below already leaves at least
        // twice the estimated work, even if the estimate just rose.
        // Compare the forecast itself to the lead actually used. A
        // replay floor can hide real spare time behind a flat lead.
        if step.alignment != 0 || step.spacing != 1 || prior < LEAD_MARGIN
            || (earliest > due + tick() && self.slowest + LEAD_MARGIN >= prior && self.slowest > LEAD_MARGIN / 2)
            || after + LEAD_MARGIN > earliest || self.slowest + LEAD_MARGIN > LEAD_MAX
        {
            return false;
        }
        let proposed = self.next - tick();
        let target = proposed + lead;
        // Keep the same worker tick, at least 1 ms of total lead and
        // at least half the margin beyond the estimated work.
        if target != due + prior + tick() || earliest + LEAD_MARGIN > target
            // Borrow from the optional floor, never from the work estimate.
            || earliest + self.slowest + LEAD_MARGIN / 2 > target
        {
            return false;
        }
        self.next = earliest;
        self.aligned_lead = Some(target - earliest);
        step.spacing = 0;
        true
    }

    /// If work ran through several reads, use the newest due place and
    /// count the older ones. Keep the grid phase even when we need no wait.
    fn advance_past_work(&mut self, after: Instant) -> u32 {
        if after <= self.next {
            return 0;
        }
        let elapsed = (after - self.next).as_nanos() / tick().as_nanos();
        let passed = u32::try_from(elapsed).unwrap_or(u32::MAX);
        self.next += tick() * passed;
        passed
    }
}

const MAX_SKIP_DETAILS: usize = 16;

mod replay_coverage;
mod center_entry;
mod pitch_grid;

/// Constant space per run. Serialize once, after the run has restored its fields.
#[derive(Default, serde::Serialize)]
struct ReadTiming {
    /// Number of idle pitch-grid steps retained on the original worker grid.
    replay_lead_adjustments: u64,
    reads: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay_coverage: Option<replay_coverage::Coverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pitch_grid: Option<pitch_grid::Observer>,
    skipped_during_work: u64,
    timer_waits: u64,
    timer_fallbacks: u64,
    max_start_gap_us: u128,
    max_wake_delay_us: u128,
    max_work_us: u128,
    max_after_write_us: u128,
    skip_events: u64,
    first_skips: Vec<SkippedRead>,
    last_skip: Option<SkippedRead>,
    #[serde(skip)]
    // Same monotonic stamps as observe_read, retained for one read only.
    previous: Option<[Instant; 4]>,
}

/// The read immediately before a skip, including any late start of its own.
/// Overhang is measured past the current due place, which can be several
/// ticks later. The part through the write is included in the total.
/// These are elapsed intervals and can include preemption.
#[derive(Clone, Copy, serde::Serialize)]
struct PreviousWork {
    due_gap_us: u128,
    start_delay_us: u128,
    work_us: u128,
    after_write_us: u128,
    write_overhang_us: u128,
    overhang_us: u128,
}

#[derive(Clone, Copy, serde::Serialize)]
struct SkippedRead {
    read: u64,
    places: u32,
    wake_delay_us: u128,
    work_us: u128,
    after_write_us: u128,
    previous_wait: Option<ps3300_midi::engine::TimerTrace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous_work: Option<PreviousWork>,
    phase: Option<ReadPhase>,
}

/// The feeder and its clock stay paired even if the hub's mic role is replaced.
struct ReplayFeed {
    play: Arc<AtomicBool>,
    input: Arc<HubInput>,
    began: Arc<OnceLock<u64>>,
    source_samples: u64,
}

impl ReplayFeed {
    fn new(swap: &MicSwap) -> Self {
        Self {
            play: swap.play.clone(),
            input: swap.input.clone(),
            began: swap.began.clone(),
            source_samples: swap.source_samples,
        }
    }

    // Use exactly the end passed to read_mic_window. Fetching written() after
    // analysis or dispatch can advance the cursor through the end of the file.
    fn window(&self, written: u64, size: u64, read_ok: bool, cc_changes: usize, note_events: usize) -> ReplayWindow {
        let end = self.began.get().map_or(0, |first| written.saturating_sub(*first));
        let sample = end.checked_sub(1);
        let overlap = end.min(self.source_samples).saturating_sub(end.saturating_sub(size));
        let region = if !read_ok {
            "unavailable"
        } else if end == 0 {
            "pre_roll"
        } else if end <= self.source_samples {
            "source"
        } else if overlap > 0 {
            "window_overlap"
        } else {
            "padded_tail"
        };
        ReplayWindow {
            region,
            sample,
            sample_rate: self.input.sample_rate,
            source_samples: self.source_samples,
            window_samples: size,
            source_in_window: read_ok.then_some(overlap),
            cc_changes,
            note_events,
        }
    }
}

/// The actual read followed by the skip. Zero-based sample like note_trace.
/// Controller and note counts describe the policy request, before the worker.
#[derive(Clone, Copy, serde::Serialize)]
struct ReplayWindow {
    region: &'static str,
    sample: Option<u64>,
    sample_rate: u32,
    source_samples: u64,
    window_samples: u64,
    source_in_window: Option<u64>,
    cc_changes: usize,
    note_events: usize,
}

/// Captured only on a missed read. The write time uses the send log's
/// clock so actual port handoffs can be compared with this prediction.
#[derive(Clone, Copy, serde::Serialize)]
struct ReadPhase {
    prior_lead_us: u128,
    proposed_lead_us: u128,
    first_target_from_due_us: Option<u128>,
    next_from_start_us: u128,
    write_on_send_log_us: u128,
    during_alignment: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    for_late_write: Option<u32>,
    during_work: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay_window: Option<ReplayWindow>,
    /// Absent if the replay ends before the next completed read.
    #[serde(skip_serializing_if = "Option::is_none")]
    following_window: Option<ReplayWindow>,
}

impl Pace {
    fn skip_phase(&self, [due, began, wrote]: [Instant; 3], prior: Duration, grid: Option<Instant>,
                  zero: Instant, (step, passed): (ReadStep, u32)) -> Option<ReadPhase> {
        let skipped = step.skipped();
        (skipped > 0 || passed > 0).then(|| {
            // Undo all advances to recover the first target before discarding
            // missed places. With no worker grid there is no target to report.
            let first = self.next - tick() * passed - tick() * skipped;
            let lead = self.aligned_lead.unwrap_or_else(|| self.lead());
            ReadPhase {
                prior_lead_us: prior.as_micros(),
                proposed_lead_us: lead.as_micros(),
                first_target_from_due_us: grid.map(|_| (first + lead).saturating_duration_since(due).as_micros()),
                next_from_start_us: self.next.saturating_duration_since(began).as_micros(),
                write_on_send_log_us: wrote.saturating_duration_since(zero).as_micros(),
                during_alignment: step.alignment,
                for_late_write: (step.reserved > 0).then_some(step.reserved),
                during_work: passed,
                replay_window: None,
                following_window: None,
            }
        })
    }
}

impl ReadTiming {
    // The two observations bracket a gap. Neither reconstructs the unobserved
    // samples. Consecutive skips share a read, even beyond the first 16 events.
    fn replay_windows(&mut self, phase: &mut Option<ReadPhase>, read: impl FnOnce() -> ReplayWindow) {
        let previous = self.last_skip.as_mut().filter(|s| s.read == self.reads);
        if previous.is_none() && phase.is_none() && self.replay_coverage.is_none() {
            return;
        }
        let window = read();
        if let Some(coverage) = &mut self.replay_coverage {
            coverage.observe(self.reads + 1, window);
        }
        if let Some(now) = phase {
            now.replay_window = Some(window);
        }
        if let Some(prev) = previous
            && let Some(p) = &mut prev.phase
            && p.replay_window.is_some()
        {
            p.following_window = Some(window);
            if let Some(saved) = self.first_skips.last_mut().filter(|s| s.read == prev.read) {
                *saved = *prev;
            }
        }
    }

    fn wake_delay(&self, due: Instant, began: Instant) -> u128 {
        // A read cannot wake while the previous read is still working.
        let available = self.previous.map_or(due, |[_, _, _, finished]| due.max(finished));
        began.saturating_duration_since(available).as_micros()
    }

    fn observe_read(&mut self, [due, began, wrote, after]: [Instant; 4], skipped: u32, timer: Option<ps3300_midi::engine::TimerTrace>, phase: Option<ReadPhase>) -> (u128, u128) {
        self.reads += 1;
        if let Some(t) = timer {
            self.timer_waits += 1;
            self.timer_fallbacks += u64::from(t.fallback);
        }
        let wake_delay_us = self.wake_delay(due, began);
        let previous = self.previous.replace([due, began, wrote, after]);
        if let Some([_, last, _, _]) = previous {
            self.max_start_gap_us = self.max_start_gap_us.max((began - last).as_micros());
        }
        let work_us = (wrote - began).as_micros();
        let after_write_us = (after - wrote).as_micros();
        self.max_wake_delay_us = self.max_wake_delay_us.max(wake_delay_us);
        self.max_work_us = self.max_work_us.max(work_us);
        self.max_after_write_us = self.max_after_write_us.max(after_write_us);
        if skipped > 0 {
            let previous_work = previous.map(|[prior_due, prior_began, prior_wrote, prior_after]| PreviousWork {
                due_gap_us: due.saturating_duration_since(prior_due).as_micros(),
                start_delay_us: prior_began.saturating_duration_since(prior_due).as_micros(),
                work_us: (prior_wrote - prior_began).as_micros(),
                after_write_us: (prior_after - prior_wrote).as_micros(),
                write_overhang_us: prior_wrote.saturating_duration_since(due).as_micros(),
                overhang_us: prior_after.saturating_duration_since(due).as_micros(),
            });
            let detail = SkippedRead { read: self.reads, places: skipped, wake_delay_us, work_us, after_write_us, previous_wait: timer, previous_work, phase };
            self.skip_events += 1;
            if self.first_skips.len() < MAX_SKIP_DETAILS {
                self.first_skips.push(detail);
            }
            self.last_skip = Some(detail);
        }
        (work_us, after_write_us)
    }
}

/// The place nearest `t` on the 10 ms grid that `grid` is a place of.
fn nearest_on_grid(t: Instant, grid: Instant) -> Instant {
    let ticks = |d: Duration| (d.as_secs_f64() * TICK_HZ).round() as u32;
    if t >= grid { grid + tick() * ticks(t - grid) } else { grid - tick() * ticks(grid - t) }
}

/// Why a run ended whose synth went away or came back as another connection.
const CONNECTION_CHANGED: &str = "the MIDI connection changed";

/// Why a run lost the synth, if it has: the level guard's message when the guard's stop sent the
/// PANIC, else what `lost_control` says. A guard's stop is kept in the hub before its PANIC goes,
/// and is read once its PANIC's outcome is in, so the message says sent only when it was.
///
/// Both places that see a PANIC read it here: the check at the top of each tick, and a write the
/// PANIC refused. A guard's PANIC can land between the two, and the write then sees it first; with
/// only the check reading the guard, that run said the generic `STOPPED_BY` instead
/// (`the_level_guard_stops_a_loud_policy_run` failed that way now and then).
///
/// The loop looks for another connection by itself first, and one that comes after that look is seen here.
/// The report says it in the same words, whichever saw it.
fn lost_why(job: &Ps3300McpServer, panics: u64, guard_job: &str, since_ms: u64) -> Option<String> {
    let mut why = job.lost_control(panics)?;
    if why == ps3300_midi::operation::CONNECTION_CHANGED {
        why = CONNECTION_CHANGED.into();
    }
    Some(job.guard_stop_blocking(guard_job, since_ms).map_or(why, |t| t.message()))
}

/// The file in `dir` that holds `mic`'s voice profile: the device name with anything but letters,
/// digits, `-` and `_` made `_`, then the channel. None without a folder or a mic.
fn voice_profile_file(dir: Option<&Path>, mic: Option<&HubInput>) -> Option<PathBuf> {
    let (dir, mic) = (dir?, mic?);
    let name: String = mic.device.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    Some(dir.join(format!("{name}-ch{}.json", mic.channel)))
}

/// The profile kept at `path`, if there is one and it reads back whole; a file that does not is
/// logged and left for the next save to replace.
fn read_voice_profile(path: &Path) -> Option<policy::VoiceProfile> {
    let text = std::fs::read_to_string(path).ok()?;
    match serde_json::from_str::<policy::VoiceProfile>(&text) {
        Ok(p) if p.is_sound() => {
            tracing::info!(file = %path.display(), readings = p.readings(), "a Stage run starts from this mic's voice profile");
            Some(p)
        }
        Ok(_) => {
            tracing::warn!(file = %path.display(), "voice profile not used: its counts do not agree; the run starts from the studio singers");
            None
        }
        Err(e) => {
            tracing::warn!(file = %path.display(), error = %e, "voice profile not used: it does not parse; the run starts from the studio singers");
            None
        }
    }
}

/// Write `profile` to `path`, replacing what was there. Whether it is there now.
fn keep_voice_profile(path: &Path, p: &policy::VoiceProfile) -> bool {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| serde_json::to_vec(p).map_err(std::io::Error::other))
        .and_then(|bytes| ps3300_core::save_jail::write_replacing(path, &bytes));
    match &saved {
        Ok(()) => tracing::debug!(file = %path.display(), readings = p.readings(), "kept this mic's voice profile"),
        Err(e) => tracing::warn!(file = %path.display(), error = %e, "voice profile not kept"),
    }
    saved.is_ok()
}

/// Keeps a run's voice profile as it is learned, every `KEEP_EVERY` ticks, so a crash or a quit
/// loses seconds and not the run. Each write is a thread of its own, off the 10 ms tick, and the
/// next waits for it: `keep` joins the one before, so the newest profile is the one left. Every
/// way a run ends passes through the last `keep`, except a panic on its thread or the process
/// exiting, which leave the last one written. A run of hours writes only what changed, so one that
/// waits for a voice leaves the disk alone, and the log has one line for it, at its end.
#[derive(Default)]
struct Keeper {
    writing: Option<std::thread::JoinHandle<bool>>,
    /// What the file holds, or will once `writing` ends.
    kept: Option<policy::VoiceProfile>,
    /// Files written.
    writes: u64,
}

/// 10 s.
const KEEP_EVERY: u64 = 1000;

impl Keeper {
    fn busy(&self) -> bool {
        self.writing.as_ref().is_some_and(|w| !w.is_finished())
    }

    /// None (too few readings yet) writes nothing.
    fn keep(&mut self, path: &Path, profile: Option<policy::VoiceProfile>) {
        self.finish();
        let Some(p) = profile.filter(|p| self.kept.as_ref() != Some(p)) else { return };
        let path = path.to_path_buf();
        self.kept = Some(p.clone());
        self.writes += 1;
        self.writing = Some(std::thread::spawn(move || keep_voice_profile(&path, &p)));
    }

    fn finish(&mut self) {
        let Some(w) = self.writing.take() else { return };
        let written = w.join().unwrap_or_else(|_| {
            tracing::warn!("a voice profile was not kept: its writer panicked");
            false
        });
        if !written {
            self.kept = None;
        }
    }
}

/// The mic a run reads and its reader. A policy the keys suffice for (`Policy::keys_suffice`) runs
/// on without one: it starts with no mic open, a mic that stops leaves it playing from its keys, and
/// a mic that delivers again is taken up. Each change is logged and kept for the window in the
/// slot's `mic_missing`. A policy swapped in that reads no voice needs none and misses none. Any
/// other ends with its mic, and so does a replay with its take.
struct Ear {
    mic: Option<Arc<HubInput>>,
    reader: Option<LiveVoice>,
    /// The room this mic stands in, known from what it heard before the run read it. None in a
    /// replay: a take is not this room, and its results repeat.
    room: Option<VoiceGate>,
}

impl Ear {
    fn new(mic: Option<Arc<HubInput>>, gate_dbfs: f32, replaying: bool) -> Self {
        let room = mic.as_ref().filter(|_| !replaying).map(|m| VoiceGate::knowing(&m.last_seconds(ROOM_BEFORE_S), m.sample_rate));
        let mut ear = Self { mic, reader: None, room };
        ear.gate_at(gate_dbfs);
        ear
    }

    /// Read against another gate. The room is the same one.
    fn gate_at(&mut self, gate_dbfs: f32) {
        self.reader = self.mic.as_ref().map(|m| LiveVoice::new(m.sample_rate, gate_dbfs));
    }

    /// The mic stopped, for `why`; the slot says so when the policy `reads` it.
    fn lose(&mut self, slot: &Slot, why: String, reads: bool) {
        tracing::warn!("{}: {why}", if reads { "the policy goes on from its keys alone" } else { "the policy reads no voice and goes on" });
        *self = Self { mic: None, reader: None, room: None };
        let mut s = lock_slot(slot);
        (s.mic, s.mic_missing) = (false, reads.then_some(why));
    }

    /// Take up the hub's mic if it delivers, and learn its room. True when it did. A program's run takes
    /// it up only when the person allows that, and then `permit` holds what it was let in with.
    fn find(&mut self, slot: &Slot, hub: &AudioHub, gate_dbfs: f32, permit: &mut Option<Recording>) -> bool {
        let Some(mic) = hub.input(Role::Mic).filter(|m| m.is_live()) else { return false };
        if lock_slot(slot).program {
            match mic_rule::let_in(hub, Role::Mic, &mic) {
                Ok(let_in) => *permit = Some(let_in),
                Err(why) => {
                    // Asked several times a second, and said once.
                    let mut s = lock_slot(slot);
                    if s.mic_missing.as_ref() != Some(&why) {
                        tracing::warn!(mic = %mic.device, "the policy goes on from its keys alone: {why}");
                        s.mic_missing = Some(why);
                    }
                    return false;
                }
            }
        }
        tracing::info!(mic = %mic.device, "the policy reads the voice again");
        *self = Self::new(Some(mic), gate_dbfs, false);
        let mut s = lock_slot(slot);
        (s.mic, s.mic_missing) = (true, None);
        true
    }
}

/// Read which panels the policy plays are switched off on the mixer, and log it when that changes.
fn follow_panels_off(said: &mut Option<String>, runner: &Runner, live: &HardwarePatch) {
    let off = runner.policy().panels_off(live);
    if off != *said {
        match &off {
            Some(off) => tracing::warn!("policy {}: {off}", runner.policy().name()),
            None => tracing::info!("policy {}: every panel it plays is on", runner.policy().name()),
        }
        *said = off;
    }
}

/// Where the run's sentence stands, with how late it was and why it ends. Whoever writes the run's status
/// takes it from here, or one of them would write zeros over the figures.
fn phrase_now(runner: &Runner, watch: &Watch, resting: Option<&Rest>) -> Option<LivePhrase> {
    let ends = resting.and_then(|r| r.why.clone());
    runner.live_phrase().map(|phrase| LivePhrase { timing: watch.timing(), ends, ..phrase })
}

/// Why a run of `policy` has to fall silent now that Call is open, if nobody on a call may hear it. Call
/// is only read, whichever way it was opened.
fn call_was_opened(policy: &Policy, hub: &AudioHub, from_window: bool) -> Option<String> {
    OffCall::of(policy).filter(|_| !hub.call_private())?;
    tracing::warn!("{CALL_OPENED} while a sentence played, so it falls silent");
    // The pages say themselves what to press.
    Some(if from_window { CALL_OPENED.into() } else { format!("{CALL_OPENED}. Ask the person to mute Call before it plays again.") })
}

/// Tell what the run's sentence does now to what a keep reads, and then to the status that the window
/// and get_job show. The status is never ahead, so what a person sees turned is what is kept.
fn tell_phrase(engine: &Engine, slot: &Slot, phrase: Option<LivePhrase>) {
    if let Some(phrase) = phrase {
        lock_slot(slot).played.turned(&phrase);
        engine.follow_phrase(phrase);
    }
}

/// Read whether a channel volume set by hand keeps the policy's sentence silent, and log it when that
/// changes.
fn follow_sentence_shut(said: &mut Option<String>, runner: &Runner, by_hand: [u8; 3]) {
    let shut = runner.policy().sentence_shut(by_hand);
    if shut != *said {
        match &shut {
            Some(why) => tracing::warn!("policy {}: {why}", runner.policy().name()),
            None => tracing::info!("policy {}: no channel volume keeps a sentence silent now", runner.policy().name()),
        }
        *said = shut;
    }
}

/// A replay has known silence before the first feeder block. Pad only the reader's
/// buffer so the sample clock and saved take still refer to the real input.
fn read_mic_window(mic: &HubInput, w: u64, n: u64, replaying: bool, buf: &mut Vec<f32>) -> bool {
    buf.clear();
    if w < n {
        if !replaying || w == 0 {
            return false;
        }
        buf.resize((n - w) as usize, 0.0);
    }
    // Ring reads can succeed with a short prefix when the requested end
    // is in the future. Never pass a partial window to the voice reader.
    if mic.read_into(w.saturating_sub(n), w, buf).is_err() || buf.len() as u64 != n {
        buf.clear();
        return false;
    }
    true
}

/// The runner's loop, on its own thread. Returns the report and why it stopped early, if it did.
fn run_blocking(r: PolicyRun, instrument: Option<&ps3300_audio::call::PrivateInstrument>) -> (Value, Option<String>) {
    // run_policy sends the ticket once launched; a launch refused drops the sender, and then
    // there is no run and no restore to end.
    let Ok(ticket) = r.go.recv() else {
        return (json!({ "stopped": "the launch was refused" }), Some("the launch was refused".to_string()));
    };
    let engine = r.job.engine().clone();
    if let Some(route) = r.guarded_route && let Some(op) = ps3300_midi::operation::Operation::current() {
        op.bind_route(route);
    }
    let start = Instant::now();
    #[cfg(test)]
    let start = start.checked_sub(r.job.already_ran).expect("the machine has been up for as long");
    let gate = r.policy.voice_gate_dbfs();
    let replaying = r.replay_feed.is_some();
    let mut permits = r.permits;
    let mut ear = Ear::new(r.mic.clone(), gate, replaying);
    // A synth-reading policy reads the synth's own output through the same analysis; the lag
    // figures name the reader's windows, so when both are read the mic's stand for both.
    let mut synth_reader = r.synth.as_ref().map(|s| LiveVoice::new(s.sample_rate, gate));
    let lags_of = |v: &LiveVoice| {
        let (level, pitch, formants) = v.centre_lag_ms();
        (level, pitch, formants, v.spectrum_lag_ms())
    };
    let lags = ear.reader.as_ref().or(synth_reader.as_ref()).map(lags_of);
    let mut latency = Latency::for_run(lags);
    latency.follow(&r.policy);
    // The job name the level guard stops this run under (start_policy_with), to say so.
    let guard_job = format!("run_policy {}", r.policy.name());
    let mut runner = Runner::new(r.policy);
    runner.tune_phrase_to(lock_slot(&r.slot).tuning);
    engine.ride(ticket, runner.policy().turnable());
    // A live mic's voice profile: read before the first tick, kept after the last. A replay reads
    // a take, not this mic's chain, and starts from the studio prior every time, so its results
    // repeat. The first mic a run started without one takes up is read and kept the same way; any
    // after a run's first gives no profile, since a run learns one mic's voice.
    let mut had_mic = r.mic.is_some();
    let mut profile_file = if replaying { None } else { voice_profile_file(r.job.voice_profiles_dir.as_deref(), r.mic.as_deref()) };
    let mut old_profile = profile_file.as_deref().and_then(read_voice_profile);
    if let Some(p) = &old_profile {
        runner.start_from_voice(p);
    }
    // A replay's hold_keys: LEFT plays them through the runner, so they are released with its
    // notes however the run ends, and the key inputs read them with the keyboard's.
    // The window's keys are played the same way.
    let mut replay_keys = r.hold_keys.clone();
    let mut window_keys: Vec<u8> = Vec::new();
    let mut physical = PhysicalHolds::default();
    let (mut buf, mut waiting): (Vec<f32>, Vec<Waiting>) = (Vec::new(), Vec::new());
    let (mut late_ticks, mut updates, mut saver_warnings) = (0u64, 0u64, 0usize);
    let mut skipped_reads = 0u64;
    let mut last_inputs = PolicyInputs::default();
    let clock = engine.policy_timer();
    let mut read_timing = ReadTiming {
        pitch_grid: r.pitch_grid.then(|| pitch_grid::Observer::new(r.pitch_fall)),
        replay_coverage: r.replay_feed.as_ref().zip(ear.reader.as_ref())
            .map(|(feed, reader)| replay_coverage::Coverage::new(feed, reader)),
        first_skips: Vec::with_capacity(MAX_SKIP_DETAILS),
        ..Default::default()
    };
    let mut note_trace = r.note_trace;
    let mut attack_trace = r.attack_trace;
    let mut timer = None;
    let started_ms = unix_ms();
    let (mut panels_off, mut sentence_shut) = (None, None);
    follow_panels_off(&mut panels_off, &runner, &engine.live_patch());
    let mut watch = Watch::new(engine.as_ref());
    engine.set_policy_status(Some(PolicyStatus {
        phrase: phrase_now(&runner, &watch, None),
        ..latency.stage(&runner, started_ms, r.duration, r.from_window, None, panels_off.clone())
    }));
    let mut echo = MicEcho::default();
    // What the window shows of the voice, and when a key was last down: the room is not learned
    // from what the synth leaves in it.
    let (mut over_gate_db, mut shown_over_gate_db): (Option<f32>, Option<f32>) = (None, None);
    let mut keys_at: Option<Instant> = None;
    // An outside clock the window follows.
    let scenes = crate::scene_tools::desk_of(&engine);
    let (mut synth_in_mic, mut keeper) = (SynthInMic::default(), Keeper::default());
    // Clears the window's view of the run however the loop ends, a panic on this thread included.
    let stage = ClearStage(engine.clone(), ticket);
    // The Call callback can outlive this tick, operation and even the
    // output selected in Settings. Give it only lock-free validity checks.
    let performance = instrument.and_then(|guard| {
        let route = r.guarded_route?;
        let op = ps3300_midi::operation::Operation::current()?;
        let engine = engine.clone();
        let panics = r.panics;
        guard.bind_performance(move || {
            op.valid(&engine) && engine.panic_count() == panics
                && engine.route_generation() == route && ticket.is_current(&engine)
        })
    });
    // The live figures' record. Its drop ends it, on this thread's panic too (`run_ticks`).
    let mut record = RunRecorder::begin(engine.clone(), r.job.midi_mode().require_per_panel().is_err());
    let match_look = r.job.policies().match_look.writer();
    let initial_match = engine.live_patch();
    if let Some(feed) = &r.replay_feed {
        feed.play.store(true, Ordering::SeqCst);
    }
    let mut pace = Pace::new(Instant::now(), Duration::ZERO);
    let mut center = r.center_entry.map(center_entry::Buffer::new);
    if r.pitch_grid && r.pitch_lead {
        pace.lead_floor = tick() / 2;
    }
    let send_zero = engine.send_log().instant(Duration::ZERO);
    let mut resting: Option<Rest> = None;
    // When the sentence's patch was last written, the setup before this loop first, and whether the log
    // says that it left late.
    let (mut laid, mut laid_late) = (Instant::now(), false);
    let mut kept_before = policy::KeptBefore::default();
    let began_on = r.guarded_route.unwrap_or_else(|| engine.route_generation());
    // The connection the run holds to, once it has one to hold to.
    let mut route = r.guarded_route;
    let stopped = loop {
        let now = Instant::now();
        if route.is_some_and(|route| engine.route_generation() != route) {
            break Some(format!("the policy stopped: {CONNECTION_CHANGED}"));
        }
        if let Some(why) = lost_why(&r.job, r.panics, &guard_job, r.made_ms) {
            break Some(format!("the policy stopped: {why}"));
        }
        if let Some(why) = lock_slot(&r.slot).stop.take() {
            break Some(format!("the policy stopped: {why}"));
        }
        let (saver, sounds, freed) = engine.read(|s| (s.limiter.speaker_saver, s.sounds_replaced(), kept_before.let_go(&s.hands)));
        if !saver {
            break Some("the policy stopped: the speaker saver was turned off, and a policy runs only under it".to_string());
        }
        // Nothing lays the sentence's patch again, and the sound that took its place is the one to
        // hear, so the run ends at once, a key down or not.
        if runner.policy().spec().phrase.is_some() && lock_slot(&r.slot).sounds != sounds {
            break Some(format!("the policy stopped: {ANOTHER_SOUND}"));
        }
        if instrument.is_some() && let Err(why) = r.job.hub().checked_instrument_return() {
            tracing::warn!("Analog speech stopped. {why}");
            break Some(format!("Analog speech stopped. {why}"));
        }
        let ran = now.saturating_duration_since(start);
        // Test only: the length in ticks made, so a tick that came late is not a tick lost.
        #[cfg(test)]
        let ran = if r.job.length_in_ticks { tick().mul_f64(runner.ticks() as f64) } else { ran };
        // A sentence ends in silence, whether it was asked to or has reached its length.
        let over = r.duration.is_some_and(|d| ran >= d);
        if resting.is_none() {
            // Asked before the slot is locked: Call has a lock of its own.
            let call = call_was_opened(runner.policy(), r.job.hub(), r.from_window);
            let mut slot = lock_slot(&r.slot);
            let rest = slot.rest.take();
            // Call is told of by itself unless it is the reason.
            let call_open = rest.is_none() && call.is_some();
            let asked = rest.or(call);
            if over || asked.is_some() {
                if runner.hush_phrase() {
                    // No swap and no move is taken from here (`SlotState::closed`). A swap left
                    // before this stays in the slot, and the report names it.
                    slot.resting = true;
                    // No hand holds a replay's keys, so none would ever lift them.
                    replay_keys.clear();
                    resting = Some(Rest { call_open, ..Rest::new(asked, now) });
                } else if let Some(why) = asked {
                    break Some(format!("the policy stopped: {why}"));
                }
            }
        }
        if let Some(rest) = &mut resting {
            rest.call(!r.job.hub().call_private());
            // A sound that rings goes on under LEFT's shut volume, which the player's own patch opens.
            let rings = runner.left_rings(now.saturating_duration_since(start).as_secs_f64());
            let release_ms = engine.read(|s| ps3300_core::phrase::release_ms(&s.live_patch));
            if !rings && rest.over(now, Duration::from_secs_f64(release_ms / 1000.0)) {
                break rest.why.as_ref().map(|why| format!("the policy stopped: {why}"));
            }
        } else if over {
            if center.as_ref().is_some_and(center_entry::Buffer::pending_notes) {
                break Some("CENTER replay ended with buffered notes".into());
            }
            break read_timing.pitch_grid.as_ref().and_then(pitch_grid::Observer::at_deadline);
        }
        let swap = if resting.is_none() { lock_slot(&r.slot).next.take() } else { None };
        if let Some(p) = swap {
            if r.pitch_grid {
                break Some("the policy changed during a pitch grid replay".into());
            }
            if p.spec().phrase.is_some() && runner.policy().spec().phrase.is_none() {
                // A sentence that comes into a run holds it to the connection and the sound of now.
                route.get_or_insert_with(|| engine.route_generation());
                lock_slot(&r.slot).sounds = sounds;
            }
            {
                let slot = lock_slot(&r.slot);
                slot.played.swapped(p.clone());
                // The moves that wait were made on this policy (`SlotState::swap_in`).
                if let Some(by) = &slot.phrase_move {
                    slot.played.moved(by);
                }
                if let Some(by) = &slot.gesture {
                    slot.played.gesture_moved(by);
                }
            }
            // A dial dragged swaps many times a second; the readers keep what they follow.
            if p.voice_gate_dbfs() != runner.policy().voice_gate_dbfs() {
                ear.gate_at(p.voice_gate_dbfs());
                if let Some(s) = &r.synth {
                    synth_reader = Some(LiveVoice::new(s.sample_rate, p.voice_gate_dbfs()));
                }
            }
            latency.follow(&p);
            // Vocoder's dials change its setup as it plays, and another sentence brings its own. Set
            // here, on the thread the rules write from, so no rule of the policy before writes after it.
            let setup = (p.spec().vocoder || p.spec().phrase.is_some()) && p.spec().setup != runner.policy().spec().setup;
            // A drag can replace the policy on every tick. Retire the previous
            // target now, without rebuilding the whole report on every edit.
            if runner.live_spread().is_some() {
                if let Some(report) = r.live.lock().unwrap_or_else(|e| e.into_inner()).as_object_mut() {
                    report.remove("voice_spread");
                }
                engine.follow_voice(shown_over_gate_db, None);
            }
            runner.replace(p);
            engine.ride(ticket, runner.policy().turnable());
            physical.previous.clear();
            if setup {
                let ccs = engine.read(|s| {
                    // The volumes as the run asked for them, not as the person's setting has them.
                    let live = s.run_view();
                    let mut trial = live.clone();
                    for (target, cc, value) in runner.policy().setup_beside_rules(&live) {
                        trial.set(target, cc, value);
                    }
                    // A volume the speaker saver lowers for it is the run's doing too, and noted.
                    s.limiter.enforce(&mut trial);
                    trial.diff(&live).collect::<Vec<_>>()
                });
                // Nothing is written once a stop has put the fields back, and the next look ends
                // the run.
                let _ = engine.write_restorable(ticket, &ccs, &[]);
                (laid, laid_late) = (Instant::now(), false);
            }
            updates += 1;
        }
        // The person let go of these, in the window or by an assistant.
        if !freed.is_empty()
            && let Some(lay) = runner.takes_up(&freed, &engine.read(|s| s.run_view()))
        {
            tracing::info!(policy = runner.policy().name(), laid = lay.len(), "the sentence takes up what the person let go of");
            let _ = engine.write_restorable(ticket, &lay, &[]);
        }
        if let Some(by) = lock_slot(&r.slot).phrase_move.take() {
            runner.move_phrase(&by);
        }
        if let Some(by) = lock_slot(&r.slot).gesture.as_mut().map(std::mem::take) {
            runner.move_gesture(&by);
        }
        let input_route = engine.route_generation();
        let st = engine.status();
        if let Some(playing) = stopped_by_playback(&engine, ticket, &st) {
            break Some(format!("the policy stopped: {}", overwrites(Some(playing))));
        }
        let on_screen = keys_in_window(&r.slot, now);
        window_keys = pressed(&on_screen, &st.keyboard_notes_seen.held, &window_keys);
        let played: Vec<u8> = replay_keys.iter().chain(&window_keys).copied().collect();
        // Another keyboard's key may be down while every key of the synth's is up.
        let after_rest = physical.after_rest(&st.keyboard_notes_seen).filter(|_| played.is_empty() && on_screen.is_empty());
        let mut physical_repeats = if !replaying && runner.policy().follows_physical_repeats() && engine.route_generation() == input_route {
            physical.read(input_route, &st.keyboard_notes_seen, &on_screen, &played)
        } else {
            physical.previous.clear();
            Vec::new()
        };
        if after_rest.is_none() && runner.policy().performed_phrase().is_some() {
            // Struck again under another finger, a key moves a sentence's pitch.
            physical_repeats.clear();
        }
        let mut keys = st.keyboard_notes_seen.held;
        runner.play_keys(&played);
        keys.extend(played.iter().chain(&on_screen));
        keys.sort_unstable();
        keys.dedup();
        let mut inputs = PolicyInputs {
            keys,
            physical_repeats,
            after_rest,
            time_s: now.saturating_duration_since(start).as_secs_f64(),
            clock: scenes.as_ref().and_then(|d| d.beat(now)),
            push: push_at(&r.slot, now),
            ..Default::default()
        };
        let mut sample_at = None;
        if let Some(why) = permits.synth.as_ref().and_then(|p| p.check().err()) {
            break Some(format!("the policy stopped: it reads the synth input. {why}"));
        }
        // The vocoder hears the mic by itself, whatever the rules read and while they have lost it.
        if permits.vocoder.as_ref().is_some_and(|p| p.check().is_err()) {
            break Some(format!("the policy stopped: {}", mic_rule::NOT_ALLOWED));
        }
        let taken_back = permits.mic.as_ref().is_some_and(|p| p.check().is_err());
        let gone = if taken_back {
            Some(mic_rule::NOT_ALLOWED.to_string())
        } else {
            ear.mic.as_ref().and_then(|m| m.not_live_reason()).map(|why| format!("the mic input stopped: {why}"))
        };
        if let Some(why) = gone {
            let reads = runner.policy().needs_voice();
            if replaying || reads && !runner.policy().keys_suffice() {
                break Some(format!("the policy stopped: {why}"));
            }
            permits.mic = None;
            ear.lose(&r.slot, why, reads);
            // find() can already supply a different stream below on this tick.
            inputs.voice_input_lost = true;
            // No mic hears no voice: HEARD goes out with it.
            (over_gate_db, shown_over_gate_db) = (None, None);
            engine.follow_voice(None, None);
        }
        if !inputs.keys.is_empty() {
            keys_at = Some(now);
        }
        if let Some(rest) = &mut resting {
            rest.hands(!inputs.keys.is_empty(), now);
        }
        if ear.mic.is_none()
            && runner.policy().needs_voice()
            && runner.ticks().is_multiple_of(LIVE_EVERY)
            && ear.find(&r.slot, r.job.hub(), runner.policy().voice_gate_dbfs(), &mut permits.mic)
        {
            echo = MicEcho::default();
            if latency.lags.is_none() {
                latency.lags = ear.reader.as_ref().map(lags_of);
                latency.follow(runner.policy());
            }
            let file = voice_profile_file(r.job.voice_profiles_dir.as_deref(), ear.mic.as_deref());
            if !std::mem::replace(&mut had_mic, true) {
                // No voice has been heard yet, and the keys teach the run nothing of one.
                profile_file = file;
                old_profile = profile_file.as_deref().and_then(read_voice_profile);
                if let Some(p) = &old_profile {
                    runner.start_from_voice(p);
                }
            } else if profile_file != file {
                profile_file = None;
            }
        }
        let mut over_db = None;
        let mut replay_read = None;
        let mut replay_cursor = None;
        let mut attack_read = None;
        let mut pitch = None;
        if r.pitch_grid && !inputs.keys.is_empty() {
            break Some("a key took over during a pitch grid replay".into());
        }
        if let Ear { mic: Some(mic), reader: Some(reader), room } = &mut ear {
            let trim = runner.trim_db();
            reader.set_trim_db(trim);
            let (w, n) = (mic.written(), reader.window_len() as u64);
            if !replaying && runner.ticks().is_multiple_of(LIVE_EVERY) {
                echo.follow(&engine, r.job.hub(), mic);
            }
            let read_ok = read_mic_window(mic, w, n, replaying, &mut buf);
            if let Some(feed) = &r.replay_feed
                && Arc::ptr_eq(mic, &feed.input)
            {
                replay_cursor = Some((feed, w, n, read_ok));
                if let Some(trace) = &mut attack_trace {
                    attack_read = trace.begin(feed, w, read_timing.reads + 1, now, trim, read_ok);
                }
            }
            // Only a requested trace of this exact replay takes the extra timestamps.
            if note_trace.as_ref().is_some_and(|trace| trace.observes(mic)) {
                replay_read = Some(note_trace::Reading {
                    written: w, sample_at: None, now, due: pace.next, previous_wait: timer,
                    target: pace.aligned_lead.map(|lead| pace.next + lead),
                    stages: note_trace::Stages::at_window(),
                });
            }
            if read_ok {
                // Keep the cached replay samples identical to the raw ring.
                if !replaying {
                    echo.clean(w, &mut buf);
                }
                let (mut f, mut bands) = reader.read_with_bands(&buf, runner.policy().voice_bands());
                if let Some(room) = room {
                    let keys = keys_at.is_some_and(|at| now.saturating_duration_since(at) < SYNTH_TAIL);
                    over_db = Some(room.hear(&mut f, &mut bands, runner.trim_db(), runner.policy().voice_gate_dbfs(), keys).over_db);
                }
                voice_inputs(&f, bands, &mut inputs);
                inputs.voice_window_end_s = Some(w as f64 / f64::from(mic.sample_rate));
                sample_at = mic.instant_of(w - 1);
                if let Some(read) = &mut replay_read {
                    // A second reader may supply its own timestamp for general CC latency.
                    read.sample_at = sample_at;
                    read.stages.voice = Some(Instant::now());
                }
                if let Some(observer) = &mut read_timing.pitch_grid
                    && let Some((feed, ..)) = replay_cursor
                {
                    pitch = Some(match observer.read(feed, reader, w, now, &f, &buf) {
                        Ok((batch, step)) => {
                            inputs.replay_fall_step = step;
                            batch
                        }
                        Err(why) => break Some(format!("pitch grid replay stopped: {why}")),
                    });
                }
            }
            if !replaying {
                let playing = !runner.sounding().is_empty() || !inputs.keys.is_empty();
                let synth = r.job.hub().input(ps3300_audio::Role::Synth);
                inputs.synth_in_mic = synth_in_mic.read(now, synth.as_ref(), playing, echo.status());
            }
        }
        if let (Some(synth), Some(reader)) = (&r.synth, &synth_reader) {
            if let Some(why) = synth.not_live_reason() {
                break Some(format!("the policy stopped: the synth input stopped: {why}"));
            }
            let (w, n) = (synth.written(), reader.window_len() as u64);
            buf.clear();
            if w >= n && synth.read_into(w - n, w, &mut buf).is_ok() {
                let (f, bands) = reader.read_with_bands(&buf, runner.policy().synth_bands());
                synth_inputs(&f, bands, &mut inputs);
                // When both are read the mic's newest sample stands: one arrival time per tick is
                // what the latency sample counts, and both readers draw on the same callback clock.
                if sample_at.is_none() {
                    sample_at = synth.instant_of(w - 1);
                }
            }
        }
        if let Some(read) = &mut replay_read {
            read.stages.snapshot = Some(Instant::now());
        }
        let (sees, knobs) = engine.read(|s| (s.run_sees(), s.knobs_turned()));
        runner.knobs(knobs);
        // Before this tick writes: what the last one wrote has left by now.
        record.sent(&sees.sounds);
        if r.pitch_grid && pitch.is_none() {
            break Some("pitch grid replay lost its original input".into());
        }
        if let Some(read) = &mut replay_read {
            read.stages.policy = Some(Instant::now());
        }
        let patch_waits = !engine.all_sent_since(laid);
        let settles = runner.phrase_waits(patch_waits);
        if settles && patch_waits && !laid_late && laid.elapsed() > PATCH_LATE {
            laid_late = true;
            tracing::warn!("the sentence waits: {} ms after its patch was written not all of it has left for the synth", PATCH_LATE.as_millis());
        }
        let mut writes = runner.tick_in_run_with_pitch(inputs.time_s, &inputs, &sees, pitch);
        let mut notes = runner.take_notes();
        let mut decision_at = now;
        let mut staged_sample = None;
        if let Some(buffer) = &mut center {
            let Some((_, end, _, true)) = replay_cursor else {
                break Some("CENTER replay lost its input".into());
            };
            let voiced = pitch.is_some_and(|batch| !batch.gap && batch.points.last().is_some_and(|q| {
                q.midi.is_some_and(|f| f.is_finite() && f >= 36.14) && q.level_dbfs >= -62.
                    && q.hf_share.is_none_or(|h| h < 0.5)
            })) && inputs.unvoiced == Some(0.);
            let frame = center_entry::Frame {
                writes, notes, sample_at, voiced, end,
                decided: Some(now), read: read_timing.reads + 1,
                pending: runner.pending_sung_onset().is_some(),
                held: runner.sounding().iter().any(|&(p, _)| p == 1),
                ..Default::default()
            };
            let fine = sees.sounds.get(CcTarget::Panel(1), panel::SG_FINE);
            let frame = match buffer.next(frame, now, fine,
                    || engine.cc_last_sent(CcTarget::Panel(1), panel::SG_FINE)) {
                Ok(frame) => frame,
                Err(why) => break Some(why.into()),
            };
            decision_at = frame.decided.unwrap_or(now);
            staged_sample = frame.staged_sample;
            writes = frame.writes;
            notes = frame.notes;
            sample_at = frame.sample_at;
        }
        if let Some(read) = &mut replay_read {
            read.stages.decided = Some(Instant::now());
        }
        if let Some(row) = &mut attack_read {
            row.decision(&runner, &inputs, &sees.asked, &writes);
        }
        // What the window shows is what the mode went by, so it waits for the mode's word on whose
        // sound this was.
        if let Some(over) = over_db.filter(|_| !runner.hears_only_the_synth()) {
            over_gate_db = Some(over_gate_db.map_or(over, |o| o.max(over)));
        }
        if ear.room.is_some() && runner.ticks().is_multiple_of(VOICE_EVERY) {
            shown_over_gate_db = over_gate_db.take();
            engine.follow_voice(shown_over_gate_db, runner.live_spread());
        }
        if runner.ticks().is_multiple_of(VOICE_EVERY) {
            tell_phrase(&engine, &r.slot, phrase_now(&runner, &watch, resting.as_ref()));
        }
        let before_write = Instant::now();
        let mut observed = note_trace.as_mut().zip(replay_read)
            .and_then(|(trace, read)| trace.observe(read, &read_timing, &runner, &inputs, &notes));
        if let (Some(buffer), Some((_, row))) = (&center, &mut observed) {
            row.held = buffer.held;
        }
        if !writes.is_empty() || !notes.is_empty() {
            let ccs: Vec<(CcTarget, u8, u8)> = writes.iter().map(|w| (w.target, w.cc, w.value)).collect();
            // Test only: lands a PANIC between the check at the top of the loop and this write.
            #[cfg(test)]
            tests::before_write(runner.policy().name());
            if center.is_some() && !center_entry::fresh_write(decision_at.elapsed()) {
                break Some("CENTER replay stopped before a stale buffered write".into());
            }
            if r.pitch_grid && pitch_grid::stale(now.elapsed()) {
                break Some("pitch grid replay stopped before a stale write".into());
            }
            // None once a PANIC or a playback starting has put the run's fields back.
            let written = if let Some((trace, row)) = &mut observed {
                row.stages.write = Some(Instant::now());
                let wrote = engine.write_restorable_observed(ticket, &ccs, &notes, Some(trace));
                row.write = Some(wrote.is_some());
                wrote
            } else {
                engine.write_restorable(ticket, &ccs, &notes)
            };
            let Some(warnings) = written else {
                let why = lost_why(&r.job, r.panics, &guard_job, r.made_ms);
                break Some(format!("the policy stopped: {}", why.unwrap_or_else(|| overwrites(stopped_by_playback(&engine, ticket, &engine.status())))));
            };
            saver_warnings += warnings.len();
            let wrote = Instant::now();
            if settles {
                // What it stands ready with goes with the patch.
                laid = wrote;
            }
            // A volume leaves at the level the person's setting has it.
            let left = engine.live_patch();
            if let Some(row) = &mut attack_read {
                row.admitted(&left);
            }
            let value = |w: &policy::Write| if is_volume(w.target, w.cc) { left.get(w.target, w.cc) } else { w.value };
            if let Some(buffer) = &mut center {
                buffer.summary.admitted_starts += notes.iter().filter(|n| n.velocity > 0).count() as u64;
            }
            waiting.extend(writes.iter().map(|w| {
                let at = if w.target == CcTarget::Panel(1) && w.cc == panel::SG_FINE {
                    staged_sample.or(sample_at)
                } else { sample_at };
                (w.target, w.cc, value(w), wrote, at)
            }));
        }
        let through_write = Instant::now();
        #[cfg(test)]
        {
            let mut longest = r.job.longest_step.lock().unwrap();
            *longest = (*longest).max(through_write - now);
        }
        if let Some(phrase) = runner.live_phrase() {
            let due = start + Duration::from_secs_f64(runner.phrase_due_s(now.saturating_duration_since(start).as_secs_f64()));
            let writes: Vec<(CcTarget, u8)> = writes.iter().map(|w| (w.target, w.cc)).collect();
            watch.step(engine.as_ref(), &Step { now, due, wrote: before_write, phrase: &phrase, writes: &writes });
        }
        if let Some(rest) = &mut resting {
            rest.volumes(|since| volumes_left(engine.as_ref(), since));
        }
        let prior_lead = pace.aligned_lead.unwrap_or_else(|| pace.lead());
        let previous_work = pace.slowest;
        pace.worked(now, through_write);
        record.decided(&runner, &inputs, now);
        // The editor advances before the MIDI worker. Only show a combination
        // the worker published, even when it coalesces several policy ticks.
        match_look.write(|| runner.match_look(&inputs.keys, &engine.try_match_patch(&initial_match)?, &[]));
        waiting.retain(|&(target, cc, value, wrote, at)| match engine.cc_last_sent(target, cc) {
            Some((sent, left)) if left >= wrote => {
                if sent == value {
                    let ms = |since: Instant| left.saturating_duration_since(since).as_secs_f64() * 1000.0;
                    latency.push(at.map(ms), ms(wrote));
                }
                false
            }
            _ => wrote.elapsed() < LATENCY_GIVE_UP,
        });
        // The gesture is the runner's reading of the keys, so the report shows what the rules saw.
        last_inputs = PolicyInputs { key_gesture: runner.key_gesture(), ..inputs };
        if let Some(path) = profile_file.as_ref().filter(|_| runner.ticks().is_multiple_of(KEEP_EVERY) && !keeper.busy()) {
            keeper.keep(path, runner.voice_profile(old_profile.as_ref()));
        }
        if runner.ticks() % LIVE_EVERY == 1 {
            let phrase = phrase_now(&runner, &watch, resting.as_ref());
            tell_phrase(&engine, &r.slot, phrase.clone());
            follow_panels_off(&mut panels_off, &runner, &sees.sounds);
            follow_sentence_shut(&mut sentence_shut, &runner, sees.limits);
            let status = PolicyStatus {
                phrase,
                ..latency.stage(&runner, started_ms, r.duration, r.from_window, echo.status(), panels_off.clone())
            };
            let mut live = json!({
                "policy": runner.policy().name(),
                "elapsed_s": (start.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                "ticks": runner.ticks(),
                "ccs_sent": runner.sends(),
                "inputs": last_inputs,
                "pipeline_median_ms": status.pipeline_median_ms,
                "echo": status.echo,
                "mic_missing": lock_slot(&r.slot).mic_missing.clone(),
                "updates": updates,
                "sing_key_found": runner.found_key().map(|(k, _)| k.label()),
                "mixer": engine.read(|s| s.channels_under_run()),
                "panels_off": panels_off,
            });
            if let Some(character) = runner.live_character() {
                live["character"] = json!(character);
            }
            if let Some(spread) = status.voice_spread {
                live["voice_spread"] = json!(spread);
            }
            if let Some(phrase) = &status.phrase {
                live["phrase"] = json!(phrase);
                live["phrase"]["silent"] = json!(sentence_shut);
            }
            if let Some(gesture) = runner.live_gesture() {
                live["gesture"] = json!(gesture);
            }
            if r.from_window && had_mic && !replaying {
                mic_rule::mark(&mut live, r.job.hub());
            }
            *r.live.lock().unwrap_or_else(|e| e.into_inner()) = live;
            // Stage may open for the first time after update_policy renamed this run.
            // Keep the launch identity for matching the final guard report.
            engine.set_policy_status(Some(PolicyStatus {
                guard_job: Some(guard_job.clone()),
                voice_over_gate_db: shown_over_gate_db,
                ..status
            }));
        }
        let due = pace.next;
        let grid = engine.grid_tick();
        let prior = pace.aligned_lead;
        let mut step = pace.step(grid, now);
        let after = Instant::now();
        let idle_replay = r.pitch_grid && writes.is_empty() && notes.is_empty() && waiting.is_empty()
            && center.as_ref().is_none_or(|b| !b.pending_notes() && b.pending_controls() == 0);
        if r.pitch_lead {
            let room = idle_replay && after + LEAD_MARGIN <= pace.next;
            pace.protect_late_replay(&mut step, prior, previous_work, [due, now, through_write], room);
        }
        if idle_replay && pace.retain_idle_read(&mut step, prior, [due, now, after])
        {
            read_timing.replay_lead_adjustments += 1;
        }
        // Preserve the old counter for runs compared across versions.
        if pace.next - tick() * step.spacing <= after {
            late_ticks += 1;
        }
        let passed = pace.advance_past_work(after);
        if r.pitch_lead && !writes.is_empty() {
            pace.reserve_replay_write(&mut step, passed, prior, due, through_write);
        }
        if passed == 0 && step.skipped() == 1
            && let Some(buffer) = &mut center
            && let Some(decided) = buffer.pending_decision(&waiting)
            && pace.protect_buffered_age(step, prior, [due, now, after, decided])
        {
            buffer.summary.deadline_advances += 1;
        }
        let skipped = step.skipped();
        read_timing.skipped_during_work += u64::from(passed);
        skipped_reads += u64::from(skipped) + u64::from(passed);
        let mut phase = pace.skip_phase([due, now, through_write], prior_lead, grid, send_zero, (step, passed));
        if let Some((feed, w, n, ok)) = replay_cursor {
            read_timing.replay_windows(&mut phase, || feed.window(w, n, ok, writes.len(), notes.len()));
        }
        let work = read_timing.observe_read([due, now, through_write, after], skipped.saturating_add(passed), timer, phase);
        if let Some((_, row)) = observed {
            row.skipped = Some((skipped, passed));
            row.work = Some(work);
        }
        #[cfg(test)]
        if let Some(grid) = engine.grid_tick() {
            let lead = pace.aligned_lead.unwrap_or_else(|| pace.lead());
            let place = nearest_on_grid(pace.next + lead, grid);
            let off = place.max(pace.next + lead) - place.min(pace.next + lead);
            r.job.planned_ticks.lock().unwrap().push((lead, off));
        }
        timer = if pace.next > after {
            clock.wait_for_read(pace.next)
        } else {
            None
        };
    };
    drop(performance);
    let attack_end = attack_trace.as_ref().map(|_| Instant::now());
    drop(record);
    let untaken = end_slot(&r.slot);
    // What is kept after the stop has the last step of a turn, and a move the loop did not get to.
    let last_move = lock_slot(&r.slot).phrase_move.take();
    if let Some(by) = last_move {
        runner.move_phrase(&by);
    }
    watch.finish(engine.as_ref(), Instant::now());
    let timing = watch.report(engine.as_ref());
    tell_phrase(&engine, &r.slot, phrase_now(&runner, &watch, resting.as_ref()));
    let mut releases = ps3300_midi::engine::note_trace::PolicyNoteTrace::default();
    let restored = engine.finish_restore_observed(ticket, Some(&mut releases));
    drop((stage, match_look));
    let kept: Vec<String> = restored.as_ref().map(|(o, _)| o.kept.iter().map(|(f, v)| format!("{f}={v}")).collect()).unwrap_or_default();
    tracing::info!(
        policy = runner.policy().name(),
        window = r.from_window,
        ran_s = start.elapsed().as_secs_f64(),
        stopped = stopped.as_deref().unwrap_or("it reached its length"),
        put_back = restored.as_ref().map_or(0, |(o, _)| o.put_back.len()),
        kept = ?kept,
        "policy run ended"
    );
    if let Some(path) = &profile_file {
        keeper.keep(path, runner.voice_profile(old_profile.as_ref()));
        keeper.finish();
        if let Some(p) = &keeper.kept {
            tracing::info!(file = %path.display(), readings = p.readings(), writes = keeper.writes, "kept this mic's voice profile");
        }
    }
    let mut report = runner.report();
    if let Some(buffer) = &center {
        let decided = report["notes"]["started"].as_u64().unwrap_or(0);
        report["center_entry"] = json!({"buffer_reads": 2, "mode":r.center_entry, "entries":buffer.summary,
            "buffered_controls_at_stop":buffer.pending_controls(),
            "unadmitted_starts":decided.saturating_sub(buffer.summary.admitted_starts)});
    }
    if let Some(p) = untaken {
        report["update_not_taken"] = json!(format!("update_policy left {} as the run ended; it never ran", p.name()));
    }
    report["ran_s"] = json!((start.elapsed().as_secs_f64() * 100.0).round() / 100.0);
    report["late_ticks"] = json!(late_ticks);
    report["skipped_reads"] = json!(skipped_reads);
    if let Some(call) = resting.as_ref().and_then(|rest| rest.call_beside(stopped.as_deref())) {
        report["call"] = json!(call);
    }
    if let Some(timing) = timing {
        report["phrase"]["timing"] = timing["last"].clone();
        report["timing"] = timing;
    }
    if let Some(coverage) = &mut read_timing.replay_coverage {
        coverage.finish();
    }
    report["read_timing"] = json!(read_timing);
    if r.pitch_fall {
        report["read_timing"]["pitch_grid"]["early_falls"] = json!(runner.replay_falls());
    }
    if let Some(trace) = note_trace {
        report["note_trace"] = trace.report(&engine, start);
    }
    if let (Some(trace), Some(end)) = (attack_trace, attack_end) {
        report["attack_trace"] = trace.report(&engine, start, end);
    }
    report["updates"] = json!(updates);
    report["ccs_sent"] = json!(runner.sends());
    report["speaker_saver_warnings"] = json!(saver_warnings);
    report["last_inputs"] = json!(last_inputs);
    report["latency"] = latency.json();
    report["echo"] = json!(echo.status());
    report["mic_missing"] = json!(lock_slot(&r.slot).mic_missing.clone());
    report["stopped"] = json!(stopped);
    report["panels_off"] = json!(panels_off);
    if r.from_window && had_mic && !replaying {
        mic_rule::mark(&mut report, r.job.hub());
    }
    let dispatch = restored.as_ref().map(|(out, _)| {
        note_trace::releases(&out.notes_released, releases, &engine, start)
    });
    let (exact, how) = between_steps(&engine, began_on, r.returns_skipped);
    tracing::info!("the values between two MIDI steps after the run: {exact}");
    let any = restored.is_some();
    report["restored"] = restored_json(restored);
    if any {
        report["restored"]["between_midi_steps"] = json!(exact);
    }
    if let Some(rows) = dispatch {
        report["restored"]["release_dispatch"] = Value::Array(rows);
    }
    report["patch"] = json!(format!(
        "every field the policy moved, its outputs and its setup, is back at its value from before the run (restored \
         lists them){how}. It makes no undo entry of its own; a field someone else moved during the run (a knob in the window, \
         an edit, a MIDI file's patch) is kept as they left it. A channel volume set by hand was the most the policy \
         reached on that panel, and a panel switched off by hand stayed off. On a PANIC or a trajectory or MIDI file starting, the \
         fields go back at that moment, before the playback reads the patch"
    ));
    (report, stopped)
}

/// Give a launched run the ticket it waits for. `Err` when its job has gone without it (dropped, or
/// ended by a panic, between the launch and here): the run is over then, with nothing played, and
/// what its setup moved is put back.
fn let_go(server: &Ps3300McpServer, slot: &Slot, go: &std::sync::mpsc::Sender<RestoreTicket>, ticket: RestoreTicket, name: &str) -> Result<(), String> {
    if go.send(ticket).is_ok() {
        return Ok(());
    }
    end_slot(slot);
    server.engine().finish_restore(ticket);
    server.policies().remove(slot);
    let why = format!("the job of policy {name} ended before its run began, so nothing played");
    tracing::warn!("{why}; what its setup moved is back");
    Err(why)
}

async fn run_policy_job(r: PolicyRun, mut end: RunEnd) -> Result<CallToolResult, ErrorData> {
    // The end runs on the loop's thread and not after the wait for it: a job asked to stop that
    // does not is dropped where it waits, and the thread goes on. The vocoder does not go on with it.
    let _cuts = CutsVocoder(end.vocoder.clone());
    let ran = crate::jobs::blocking(move || {
        let out = catch_unwind(AssertUnwindSafe(|| run_blocking(r, end.instrument.as_ref())));
        (out, end.end_run())
    });
    let failed = |e: &str| ErrorData::internal_error(format!("the policy thread failed: {e}"), None);
    let (out, replayed) = ran.await.map_err(|e| failed(&e.to_string()))?;
    let (mut report, stopped) = out.map_err(|_| failed("it panicked, and the app's log says where"))?;
    if let Some(v) = replayed {
        report["replay"] = v;
    }
    let text = vec![ContentBlock::text(serde_json::to_string_pretty(&report).unwrap_or_default())];
    // A run cut short reads as an error, so cancel_job's runs read as cancelled.
    Ok(if stopped.is_some() { CallToolResult::error(text) } else { CallToolResult::success(text) })
}

#[tool_router(router = policy_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// run_policy's description in full, served under the guide's Tool details.
    pub(crate) const RUN_POLICY_DETAILS: &str = "Run a policy as a job: every 10 ms it reads the voice on the mic (F1, F2, F3, level, pitch), the \
            keys held on the synth's own keyboard and the time, and moves patch fields by its rules, each smoothed, \
            mapped (in knob units or through a field's measured curve) and sent only when it moves at least one 7-bit \
            step, at most max_rate_hz per field. factory talkbox: sing while you play, and the formants set the three \
            resonator bands of every panel (a chord shares one vowel: formants are per panel) while the voice level \
            sets each panel's volume. factory voice: LEFT and CENTER as a two-band vocoder, the keys held on the \
            keyboard also sounding on CENTER, LEFT's resonators on F1 and CENTER's on F2, each volume following its \
            band of the voice (250 to 900 and 900 to 3000 Hz); RIGHT is set once to a pink-noise hiss holding the \
            12-key cluster 84 to 95 for the whole run, silent until its volume follows the consonant level (an s or \
            sh opens it, a vowel leaves it shut), its resonators set by the high band's centroid, and LEFT's and \
            CENTER's volumes ducked by the same level so the hiss replaces the tone; it needs \
            multi-channel mode. factory sing: sing a melody, or press its notes, and the sung pitch rounded to a key \
            plays a just major triad at the sung pitch, root on LEFT, fifth on CENTER, major third an octave up on RIGHT, \
            with each panel's pots detuned for the run (CENTER +2.0 cents, RIGHT -13.7); FINE bends with the voice's \
            distance from the key (vibrato, slides), the formants set the resonators, and soft singing is LEFT alone \
            while loud opens the chord and the cutoff; a note starts once the pitch holds still 20 ms over the note \
            gate, moves when the pitch stands 70 cents from it for 80 ms (100 ms for an octave or more), puts the new \
            chord on before the old one off, and ends 150 ms after the voice (40 and 40 with the setting sing_chords \
            quick); an s or a hum under 65 Hz starts nothing. With the setting sing_pitch corrected, each note sounds in tune and \
            only the voice's vibrato bends it. With the setting sing_key on a major or minor key, each note \
            of the key takes its own major or minor chord and the notes between bend it; on auto the run finds the key \
            from the notes sung and gives it as sing_key_found. Under the measured pot law table the pots go by 41h dump and need the \
            edit buffer read; the restore puts them back at 10 bits. It needs multi-channel mode. factory robot: match \
            on a flat, stepping pitch, with an octave under it and a 70 Hz beat on CENTER. factory chirp: no words, \
            three high whistles steered by the pitch and the first two formants, a scream when loud, chirps on an s; it \
            needs multi-channel mode. factory chirp_voice: talk and the character chirp's keys perform answers in its own \
            language on LEFT for as long as the voice sounds: a switch on the voice's level against its own loud level \
            holds the character's home key there and lets it go 250 ms after the level falls, so a shorter pause goes on in the same \
            phrase; a louder voice agitates it, a higher one lifts its register by up to an octave, an s chirps on \
            RIGHT, CENTER rests, and held keys perform it as in chirp; no whistle follows the mouth, and it needs \
            multi-channel mode. factory weird: strange noises, nine knobs on every panel in motion at once, wilder \
            with a louder voice, and held keys play it with no voice. factory vocoder: the words, clearly: the panels hold \
            one bright sound on the keys held or the note sung, and software lays the voice on it in 48 bands and keeps the \
            consonants; that sound goes to this computer's output, the call output and a recording's vocoder track, while \
            the synth's own output plays the plain sound (a policy of your own asks for it with vocoder: true). A rule may carry a motion (sine, steps, glide, chop or \
            chaos added to its value, at a rate and depth an input can drive). Rules may also read voice_band_dbfs (with band_hz), voice_unvoiced, \
            voice_hf_centroid_hz, voice_hf_balance_db (power from 5 to 7.9 kHz relative to 3 to 5 kHz), voice_consonant_dbfs, voice_level_own_db, voice_band_own_db and voice_consonant_own_db \
            (the same against the singer's own loud level, with sung_notes), voice_air_db (breath: 5 to 10 kHz over 2 to 5 kHz, dB), and \
            voice_head and voice_fry (head voice or falsetto, in standard deviations from plain singing at that pitch, and \
            vocal fry, in semitones under C3; a switch may read them, and Sing, Voice and Talkbox switch on them), \
            voice_match (the knobs whose sound is nearest the voice's whole spectrum, as factory match uses it: map follow on \
            reso_1 to reso_3 and cutoff, a linear map on ch_volume with sung_notes; with no key held factory match plays \
            the note sung, and a key held takes over), and carry a duck (a second input that scales the value \
            down, with an attack and a release); a policy may hold switches, mirror_keys and held_notes. \
            A policy with phrase says a saved sentence (Black cat, Fresh bread, Row your boat, Wash the cup, or a file in the app's phrases \
            folder), as {\"name\": \"said\", \"phrase\": {\"name\": \"Black cat\", \"set\": {\"speed\": 0.8, \"character\": \
            \"Low\"}}}: a key says it at the key's own pitch and the lift stops it. In set, pitch scales its melody (0 \
            holds the key's note), speed its pace, breath_db the level of its noises, and tract is a ratio on the formants (under \
            1 is a larger body, 0.85 to 1.1 keeps the words). character is Bright or Low, as far as amount says, and \
            say: true says it once with no key. The formants stay put at every key, but from key 70 (A#4) LEFT gets \
            brighter than planned, more so the higher the key. It lays its own patch, needs the synth's edit buffer read, \
            multi-channel mode and Call muted, and at its length or on cancel_job it falls silent and waits for the keys to come \
            up before the sound goes back. It does so by itself when the person opens Call: then ask them to mute it. \
            Another sound loaded under it, an Undo or a lost synth ends it at once. The \
            result's timing says how much of it left the app late, as on a busy Mac: judge no take whose late_wakes, \
            changes_late or frames_passed_over is over 0. \
            Refused while the person runs a policy \
            from the window's Stage switch. The speaker saver applies to everything it writes and it runs only while the \
            saver is on. Needs control of the synth; the whole duration_s (default 120, at most 600) is charged to the \
            governor as sound when it starts. The live mic is heard only while the person has pressed Allow recording in \
            Settings, under Microphone access for local assistants, and it stops being heard when they take that back. \
            Without it a policy that the keys can play goes on from its keys, and mic_missing says so. A policy that only \
            a voice moves, vocoder included, is refused, and needs the hub's mic input open too. One that \
            reads the synth's own output (synth_level_dbfs, synth_pitch_midi, synth_pitch_hz, synth_hf_centroid_hz, or \
            synth_band_dbfs with band_hz) needs the hub's synth input open (--audio-input at launch). A rule that reads \
            the synth hears what the policy itself is playing, which closes a loop: the level guard, the speaker saver \
            and the run's own length cap what such a rule can do, and keep it small. Stops at \
            its length, on cancel_job or PANIC, when the window takes control, or when a trajectory or MIDI file starts \
            (each rewrites the sound every tick), and it is refused while one plays; the level guard (-3 dBFS for 300 \
            ms, or the synth input going blind) stops it with PANIC, and the result says so; update_policy swaps it while it \
            runs. However it stops, every field it moved (its outputs and its setup) goes back to its value from \
            before the run, except a field someone else moved during it; the result's restored lists both. A mixer channel \
            volume set by hand, or by an edit during the run, is the most it reaches on that panel, its swells scaled in dB \
            under it; a volume the sound came with limits nothing. It switches on no panel the person switched off, and \
            panels_off names those it plays that are off. get_job shows its inputs and CCs live, and at the end the CCs sent per field and the latency from \
            input sample to CC sent (the mic's sample when the policy reads it, else the synth input's), with the synth's \
            measured 8.2 ms MIDI to sound. dry_run returns the policy written out and plays nothing. Factories talkbox, match, \
            voice, sing and robot also play from the synth's keys with no voice (key_voice: a held key reads as a voice that opens on a \
            vowel, moves on and closes when let go, and in sing it is the note sung); a voice over the gate leads. They, chirp, chirp_voice \
            and weird start with no mic input open, go on when the mic stops and take up one that delivers; the result's \
            mic_missing says why there is none. A policy with gesture plays how a sound moved on the sound there is, with no \
            recording and no rules: {\"name\": \"hum\", \"gesture\": {\"expression\": \"Rising hum\"}} for one the app has \
            (Breathe is the other), one kept by voice_to_gesture's save_expression, or one written out as frame_s and lanes \
            level_db, brightness_oct, pitch_st, strikes and decay_s. It moves the volumes, CUTOFF, COARSE and FINE around where they stand; a key starts it from \
            its top and gives the pitch, and CENTER and RIGHT play the held keys too. depth 0 leaves the sound as it is. \
            dry_run's plan gives each control's lowest, highest and mean value.";

    #[tool(
        description = "Runs a policy as a job: every 10 ms it reads the voice (F1, F2, F3, level, pitch), held keys, \
            the time and the synth's output, and moves patch fields by its rules. Factories: talkbox, match (the voice's \
            spectrum), voice, sing, robot, chirp, chirp_voice (talk, a character answers), weird, vocoder (clear words). \
            Needs control; duration_s (default 120, max 600) counts against the governor; the live voice needs Allow \
            recording in Settings. Stops at its length, on cancel_job or PANIC, or when the window does; moved fields go \
            back. dry_run plays nothing. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    pub(crate) async fn run_policy(&self, params: Parameters<RunPolicyParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("run_policy");
        let p = params.0;
        let policy = match policy_of(p.factory.as_deref(), p.policy.as_ref(), singing(self), self.policy_files()) {
            Ok(policy) => policy,
            Err(e) => {
                tracing::warn!("run_policy refused: {e}");
                return fail(format!("{e}. Nothing was started"));
            }
        };
        let seconds = p.duration_s.unwrap_or(DEFAULT_POLICY_S);
        if !(seconds.is_finite() && (1.0..=MAX_POLICY_S).contains(&seconds)) {
            return fail(format!("duration_s {seconds} is outside 1 to {MAX_POLICY_S}. Nothing was started"));
        }
        let duration = Duration::from_secs_f64(seconds);
        if p.dry_run.unwrap_or(false) {
            return ok(json!({ "dry_run": true, "policy": policy.spec(), "plan": self.plan_here(&policy), "duration_s": seconds }));
        }
        if let Some(why) = self.window_run_refusal() {
            return fail(why);
        }
        if let Err(e) = self.run_free_of_hands(&policy) {
            return fail(e);
        }
        let reads = match self.policy_can_start(&policy) {
            Ok(reads) => reads,
            Err(e) => return fail(format!("{e}. Nothing was started")),
        };
        let admitted = match self.admit(Use::Play(duration)) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        match self.start_policy(Some(&admitted), policy, duration, reads) {
            Ok(v) => ok(v),
            Err(e) => {
                self.take_back(&admitted);
                fail(e)
            }
        }
    }

    /// update_policy's description in full, served under the guide's Tool details.
    pub(crate) const UPDATE_POLICY_DETAILS: &str = "Swap the policy a run_policy job is running, between two of its 10 ms ticks: the new rules apply \
            from the next tick, and a rule with the same id and input keeps its smoothed value and its last CCs, so the \
            swap itself moves nothing. Give job_id and the new policy (or factory). Its setup, if any, is laid with no undo \
            step, as a run's own is, and goes back with the rest at the run's end. \
            The run keeps its length. push, alone or with a policy, turns up from 0 to 1 what a factory \
            mode is about, and the result says what it moves; nothing it does is saved, and 0 or the run's end puts all of \
            it back. It is refused outside 0 to 1 and on a policy that is no factory mode. \
            phrase, alone or with a policy, moves the saved sentence of a policy with a phrase section while it sounds. It takes \
            the fields of that section's set by themselves: {\"job_id\": \"job-1\", \"phrase\": {\"speed\": 1.2, \"say\": true}}. \
            pitch, speed, tract, breath_db, character and amount move it, and say: true has it say itself once at its own key with \
            no key held. as_it_was: true forgets the knobs the person turned on it on the synth, which keep saves as a sentence of \
            its own. It keeps its place, makes no undo step, and get_job's live phrase says where it stands. A sentence is \
            swapped for another sentence only: its patch goes back as its run ends, so for any other policy cancel the job and \
            start a new run_policy. mic_missing says why there is no mic when the new policy reads \
            the voice and goes on from its keys alone. Refused, with nothing applied, once the run has stopped or a \
            sentence is ending, for a policy that plays notes on CENTER and RIGHT with the synth in single-channel mode, and \
            for a policy that only a voice moves when the run has no mic or the person has not allowed it, and one that \
            reads the synth's own \
            output when the run was started without a synth input. gesture, alone or with a policy, moves a gesture's depth, \
            speed and reverse as it plays, as {\"job_id\": \"job-1\", \"gesture\": {\"depth\": 0.5}}: the depth gets there in \
            0.15 s and the place is kept. Needs control of the synth \
            (the session that started it has it).";

    #[tool(
        description = "Swap the policy a run_policy job is running, at its next 10 ms tick: a rule with the same id and \
            input keeps its state, so the swap itself moves nothing. Give job_id and the new policy (or factory). It \
            makes no undo step. The run keeps its length. push, 0 to 1, turns up a factory mode's character, \
            alone or with a policy. Refused, with nothing applied, once the run has stopped or a sentence is ending, and \
            for a policy needing an input the run was started without (mic or synth). Needs control of the synth (the \
            session that started it has it). Full rules: the guide's Tool details.",
        // phrase say: true says the sentence again on every call.
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    pub(crate) async fn update_policy(&self, params: Parameters<UpdatePolicyParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("update_policy");
        let p = params.0;
        let id = p.job_id.trim().to_string();
        if let Some(push) = p.push.filter(|push| !(0.0..=1.0).contains(push)) {
            tracing::warn!(job = %id, "update_policy refused: push {push} is outside 0 to 1");
            return fail(format!("push {push} is outside 0 to 1. The running policy is unchanged"));
        }
        if let Some(answer) = self.gesture_moved(&id, &p) {
            return answer;
        }
        if let Some(Err(e)) = p.phrase.as_ref().map(PhraseMove::check) {
            tracing::warn!(job = %id, "update_policy refused: phrase: {e}");
            return fail(format!("phrase: {e}. The running policy is unchanged"));
        }
        if let (Some(by), None, None, None) = (p.phrase, p.push, &p.factory, &p.policy) {
            return self.move_policy_phrase(&id, by);
        }
        if let (Some(push), None, None, None) = (p.push, p.phrase, &p.factory, &p.policy) {
            return self.push_policy(&id, push);
        }
        let policy = match policy_of(p.factory.as_deref(), p.policy.as_ref(), singing(self), self.policy_files()) {
            Ok(policy) => policy,
            Err(e) => {
                tracing::warn!(job = %id, "update_policy refused: {e}");
                return fail(format!("{e}. The running policy is unchanged"));
            }
        };
        let Some(slot) = self.policies().get(&id) else {
            return fail(format!("no running policy has job id {id}. get_job lists the jobs kept"));
        };
        if lock_slot(&slot).pitch_grid {
            return fail("pitch_grid keeps its original policy. Start a separate replay. The running policy is unchanged");
        }
        if p.push.is_some() && policy.push().is_none() {
            let why = no_push(policy.name());
            tracing::warn!(job = %id, "update_policy refused: {why}");
            return fail(format!("{why}. The running policy is unchanged"));
        }
        if p.phrase.is_some() && policy.spec().phrase.is_none() {
            tracing::warn!(job = %id, "update_policy refused: {NO_PHRASE}");
            return fail(format!("{NO_PHRASE}. The running policy is unchanged"));
        }
        if p.gesture.is_some() && policy.spec().gesture.is_none() {
            tracing::warn!(job = %id, "update_policy refused: {}", gesture::NO_GESTURE);
            return fail(format!("{}. The running policy is unchanged", gesture::NO_GESTURE));
        }
        if let Err(why) = self.call_lets(&policy) {
            return fail(format!("{why}. The running policy is unchanged"));
        }
        if policy.spec().phrase.is_some() && !self.engine().has_edit_buffer() {
            tracing::warn!(job = %id, "update_policy refused: {NO_EDIT_BUFFER_FOR_A_PHRASE}");
            return fail(format!("{NO_EDIT_BUFFER_FOR_A_PHRASE}. The running policy is unchanged"));
        }
        if let Err(why) = self.notes_reach_every_panel(&policy) {
            tracing::warn!(job = %id, "update_policy refused: {why}");
            return fail(format!("{why}. The running policy is unchanged"));
        }
        if policy.spec().phrase.is_none() && lock_slot(&slot).phrase {
            tracing::warn!(job = %id, "update_policy refused: {SENTENCE_STAYS}");
            return fail(format!("{SENTENCE_STAYS}. The running policy is unchanged"));
        }
        if policy.needs_voice() && !policy.keys_suffice() && !lock_slot(&slot).mic {
            if let Some(Err(why)) = self.hub().input(Role::Mic).map(|m| mic_rule::let_in(self.hub(), Role::Mic, &m)) {
                tracing::warn!(job = %id, "update_policy refused: policy {} reads the voice, and {why}", policy.name());
                return fail(format!("this policy needs the voice, and {why}. The running policy is unchanged"));
            }
            return fail(format!(
                "job {id} runs without a mic input, and this policy needs the voice, so its voice rules would never \
                 fire. Start a new run_policy with the mic open. The running policy is unchanged"
            ));
        }
        if policy.needs_synth() && !lock_slot(&slot).synth {
            return fail(format!(
                "job {id} was started without a synth input, and this policy reads the synth's own output, so its synth \
                 rules would never fire. Start a new run_policy with --audio-input so the hub hears the synth. The running \
                 policy is unchanged"
            ));
        }
        if policy.spec().vocoder != lock_slot(&slot).vocoder {
            return fail(format!(
                "job {id} and this policy differ in vocoder, which starts and stops with a run. Cancel the job and start a new \
                 run_policy. The running policy is unchanged"
            ));
        }
        if let Err(e) = self.policy_free_of_hands(&policy) {
            return fail(format!("{e}. The running policy is unchanged"));
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(format!("{e}. The running policy is unchanged"));
        }
        // Held through the setup, so the runner cannot end between this check and the swap.
        let mut state = lock_slot(&slot);
        if let Some(why) = state.closed() {
            tracing::warn!(job = %id, "update_policy refused: the policy {why}");
            return fail(format!("the policy of job {id} {why}. Nothing was applied"));
        }
        let setup = policy.spec().setup.clone().filter(|s| !s.is_empty());
        // The runner lays what a sentence's patch changes of the one before it, at the tick that takes
        // it up. Laid here too, over the sentence that sounds, it would shut the panels until then.
        let lay = setup.as_ref().filter(|_| !state.phrase);
        // A stop puts the run's fields back before its loop sees it, and a loop that hangs may not
        // see it for long. A setup written after that would stay, so none is.
        let Some(warnings) = state.ticket.and_then(|t| self.setup_restorable(t, lay, false)) else {
            tracing::warn!(job = %id, "update_policy refused: the run has stopped, and what it moved is back");
            return fail(format!("the policy of job {id} has stopped. Nothing was applied"));
        };
        let plan = self.with_the_file_left_out(&policy, policy.plan());
        if policy.spec().vocoder {
            self.hub().vocoder_speaks_as(shape_of(&policy));
        }
        state.swap_in(self.on_this_synth(policy), self.hub());
        if let Some(push) = p.push {
            tracing::info!(job = %id, push, "update_policy pushes the mode");
            state.agent_push = push;
        }
        if let Some(by) = p.phrase {
            state.move_phrase(by);
        }
        if let Some(by) = p.gesture {
            state.move_gesture(by);
        }
        let push = state.push.map(|_| state.agent_push);
        let mic_missing = state.mic_missing.clone();
        let in_tune = state.phrase.then(|| format!("{} That was found as the run started.", state.tuned));
        drop(state);
        ok(json!({
            "job_id": id,
            "plan": plan,
            "push": push,
            "tuning": in_tune,
            "safety_warnings": warnings,
            "mic_missing": mic_missing,
            "note": "The runner takes it at its next tick, within 10 ms.",
        }))
    }

    /// `plan`, which says so where a kept phrase file has the name of the app's own sentence that `policy`
    /// says: the file is not played.
    fn with_the_file_left_out(&self, policy: &Policy, mut plan: Value) -> Value {
        let left_out = policy.performed_phrase().zip(self.policy_files().phrases).and_then(|(says, kept)| kept.passed_over(says.name()));
        if let Some(why) = left_out {
            tracing::warn!("{why}");
            plan["phrase"]["left_out"] = json!(why);
        }
        plan
    }

    /// update_policy with a push and no policy: job `id` goes on as it is, pushed that far.
    fn push_policy(&self, id: &str, push: f32) -> Result<CallToolResult, ErrorData> {
        let refused = |why: String| {
            tracing::warn!(job = %id, "update_policy refused: {why}");
            fail(format!("{why}. Nothing was changed"))
        };
        let Some(slot) = self.policies().get(id) else {
            return refused(format!("no running policy has job id {id}. get_job lists the jobs kept"));
        };
        if lock_slot(&slot).push.is_none() {
            return refused(no_push("this policy"));
        }
        if let Err(e) = self.admit(Use::Edit) {
            return refused(e.to_string());
        }
        let mut state = lock_slot(&slot);
        let Some(does) = state.push.filter(|_| !state.ended) else {
            return refused(format!("the policy of job {id} has stopped"));
        };
        state.agent_push = push;
        let window = state.window_push.map(|(at, _)| at);
        drop(state);
        tracing::info!(job = %id, push, "update_policy pushes the mode: {}", does.word);
        ok(json!({
            "job_id": id,
            "push": push,
            "word": does.word,
            "moves": does.moves,
            "window_push": window,
            "note": "The runner follows from its next tick and is there within 0.4 s. A window_push comes first until the person lets go.",
        }))
    }

    /// update_policy with a move of the sentence and no policy: job `id` goes on as it is.
    fn move_policy_phrase(&self, id: &str, by: PhraseMove) -> Result<CallToolResult, ErrorData> {
        let refused = |why: String| {
            tracing::warn!(job = %id, "update_policy refused: {why}");
            fail(format!("{why}. Nothing was changed"))
        };
        let Some(slot) = self.policies().get(id) else {
            return refused(format!("no running policy has job id {id}. get_job lists the jobs kept"));
        };
        if !lock_slot(&slot).phrase {
            return refused(NO_PHRASE.into());
        }
        if let Err(e) = self.admit(Use::Edit) {
            return refused(e.to_string());
        }
        let mut state = lock_slot(&slot);
        if let Some(why) = state.closed() {
            return refused(format!("the policy of job {id} {why}"));
        }
        state.move_phrase(by);
        drop(state);
        ok(json!({
            "job_id": id,
            "phrase": by,
            "note": "The runner takes it at its next tick, within 10 ms. get_job's phrase says where the sentence stands.",
        }))
    }

    /// replay_voice's description in full, served under the guide's Tool details.
    pub(crate) const REPLAY_VOICE_DETAILS: &str = "Run a Stage mode (talkbox, match, voice, sing, robot, chirp, weird or vocoder, as the window's Stage switch runs it at \
            sensitivity_db, default +6 dB), the factory chirp_voice at that sensitivity (the switch has no position for it), or a policy of your own (policy in place of factory), on a recorded voice instead of the person at the mic: a corpus take such as sing1b \
            (corpus/voice) or a .wav under corpus/voice, the app's recordings folder (sessions/<name>/mic.wav for a kept take) or \
            the approved input folder. A shared name selects the corpus take first. The hub's mic input is swapped for one fed \
            from the file in real time at the file's own rate, the policy runs as a run_policy job for the file's length \
            plus 1 s. On every exit the previous mic or empty slot returns unless a new input took its place. \
            Analog speech or another replay holding the mic blocks playback. Also refused for what refuses run_policy: the window's Stage switch \
            running, a job or take running, a playback, the speaker saver off, single-channel mode for voice, sing and \
            the others that need multi-channel mode (chirp_voice among them), the governor. The job's result is run_policy's report (notes started, sung moves, CCs per field, restored) \
            with replay: the file, its rate and length, the mode, and what happened to the mic. save_wav writes the synth \
            input and the replayed voice after the run, and for factory vocoder \
            (or a policy with vocoder true) the words as <name>_vocoder.wav: the computer makes them, so they are in neither \
            other file, and the synth's own speakers play the plain chord. The files begin with the voice and are equally long, \
            also when the run is stopped early. The result's words says where they came out and which file holds them. No file is replaced: a name already there becomes <name>-2 and so on, and the result's renamed says so. Needs control of \
            the synth; the whole length is charged to the governor as sound. The policy's key_voice, by which held keys speak \
            for a mode while nobody sings, is left out, so what sounds in the take's pauses is the mode's answer to the \
            take: keys_speak true puts it back, and the result's replay says which. Optional note_trace_ms selects \
            a half-second window beginning at that offset in the recording. The final job report shows pitch decisions, \
            notes and MIDI dispatch there, plus the first 128 note-on decisions across the replay and dispatch for up to \
            256 note events outside the window. With it, attack_trace_ms \
            adds a separate half-second of voice references, RIGHT mixer requests and port messages. The traces add no audio and cannot establish what a listener heard.";

    #[tool(
        description = "Run a Stage mode (talkbox, match, voice, sing, robot, chirp, weird or vocoder), chirp_voice or your own policy on a \
            recorded voice, not the mic: a corpus take such as sing1b, or a .wav under recordings/, corpus/voice or \
            the approved input folder. It runs for its length plus 1 s. Analog speech or another replay can block it. \
            The prior mic returns unless replaced. Vocoder's words come from the computer and go in save_wav's third file; the synth \
            plays the plain chord. Refused for what refuses run_policy. Needs control; the length counts against the \
            governor. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    pub(crate) async fn replay_voice(&self, params: Parameters<ReplayVoiceParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("replay_voice");
        let p = params.0;
        let refused = |why: String| {
            tracing::warn!(file = %p.file, "replay_voice refused: {why}");
            fail(format!("{why}. Nothing was started"))
        };
        let sensitivity = p.sensitivity_db.unwrap_or(policy::STAGE_SENSITIVITY_DB);
        let (lo, hi) = policy::SENSITIVITY_DB;
        if !(sensitivity.is_finite() && (lo..=hi).contains(&sensitivity)) {
            return refused(format!("sensitivity_db {sensitivity} is outside {lo} to {hi}"));
        }
        let policy = match (p.factory.as_deref(), p.policy.as_ref()) {
            (Some(name), None) => match policy::factory_at(name, sensitivity, cast_for(name, singing(self), self.characters.as_ref())) {
                Some(spec) => Policy::with_files(spec, self.policy_files()),
                None => Err(format!("factory {name:?} is not one of {}", policy::FACTORY.join(", "))),
            },
            (None, Some(v)) => Policy::from_json_with_files(v, self.policy_files()),
            _ => Err("give factory or policy: exactly one of them".into()),
        };
        // A replay measures what a mode makes of the take. The key voice would fill the take's pauses
        // from the keys held, so it stays out unless it is asked for.
        let keys_speak = p.keys_speak == Some(true);
        let policy = match policy.and_then(|policy| match policy.spec().key_voice {
            Some(_) if !keys_speak => Policy::with_files(PolicySpec { key_voice: None, ..policy.spec().clone() }, self.policy_files()),
            _ => Ok(policy),
        }) {
            Ok(policy) => policy,
            Err(e) => return refused(e),
        };
        if p.attack_trace_ms.is_some() && p.note_trace_ms.is_none() {
            return refused("attack_trace_ms requires note_trace_ms to retain the note and timing evidence".into());
        }
        if p.note_trace_ms.is_some() && !policy.needs_voice() {
            return refused("note_trace_ms needs a policy that reads the replayed voice".into());
        }
        let mut hold_keys = p.hold_keys.clone().unwrap_or_default();
        if p.pitch_grid && (p.policy.is_none() || policy.spec().sung_notes.is_none()
            || policy.spec().vocoder || keys_speak || !hold_keys.is_empty())
        {
            return refused("pitch_grid needs a custom sung_notes replay without keys or vocoder".into());
        }
        if p.pitch_lead && !p.pitch_grid {
            return refused("pitch_lead requires pitch_grid".into());
        }
        if p.center_entry.is_some() && (!p.pitch_grid || p.note_trace_ms.is_none()
            || !center_entry::supported(policy.spec()) || self.midi_mode().require_per_panel().is_err())
        {
            return refused("center_entry needs pitch_grid, note_trace_ms, multi-channel mode and the vowel-tracking policy".into());
        }
        if p.pitch_fall && (!p.pitch_grid || !policy.spec().sung_notes.as_ref().is_some_and(|s| {
            s.key.is_none() && s.change_ms == Some(20.) && s.change_cents == Some(150.)
                && s.centre_ms == Some(0.) && s.ornament_ms == Some(0.)
        })) {
            return refused("pitch_fall requires pitch_grid, chromatic sung_notes, change_ms 20, change_cents 150 and centre_ms and ornament_ms 0".into());
        }
        hold_keys.sort_unstable();
        hold_keys.dedup();
        // The runner would leave a key the synth does not sound silent and say nothing.
        if let Some(&k) = hold_keys.iter().find(|k| !(cc::NOTE_MIN..=cc::NOTE_MAX).contains(*k)) {
            return refused(format!("hold_keys: {k} is not a key the synth sounds, {} to {}", cc::NOTE_MIN, cc::NOTE_MAX));
        }
        if hold_keys.len() > 16 {
            return refused(format!("hold_keys: {} keys, and a replay holds at most 16", hold_keys.len()));
        }
        let jail = self.recording_input_jail("replay_voice");
        let file = p.file.clone();
        let server = self.replay_reader();
        let (path, x, sr) = match self.replay_io(move || {
            server.check_replay_request()?;
            let path = replay_file(&jail, &file)?;
            let own = jail.default_root().and_then(|p| p.canonicalize().ok());
            let (x, sr) = read_replay_wav(&path, |path, source| {
                server.check_replay_request()?;
                server.check_wav_source(source, path, own.as_deref())
            })?;
            Ok((path, x, sr))
        }).await {
            Ok(v) => v,
            Err(e) => return refused(e),
        };
        if x.is_empty() || sr < 8_000 {
            return refused(format!("{} holds {} samples at {sr} Hz; a replay needs audio at 8 kHz or more", path.display(), x.len()));
        }
        if p.pitch_fall && sr != 48_000 {
            return refused("pitch_fall needs a 48 kHz replay".into());
        }
        if p.center_entry.is_some() && sr != 48_000 {
            return refused("center_entry needs a 48 kHz replay".into());
        }
        let seconds = x.len() as f64 / f64::from(sr);
        if let Some(from) = p.note_trace_ms && u64::from(from) * u64::from(sr) >= x.len() as u64 * 1000 {
            return refused(format!("note_trace_ms {from} must start inside the replay file"));
        }
        if let Some(from) = p.attack_trace_ms && u64::from(from) * u64::from(sr) >= x.len() as u64 * 1000 {
            return refused(format!("attack_trace_ms {from} must start inside the replay file"));
        }
        let length = seconds + REPLAY_TAIL_S;
        if length > MAX_POLICY_S {
            return refused(format!("{} runs {seconds:.1} s, and a replay runs at most {MAX_POLICY_S} s with its {REPLAY_TAIL_S} s tail", path.display()));
        }
        let vocoder = policy.spec().vocoder;
        let save = match p.save_wav.as_deref() {
            None => None,
            Some(_) if length > f64::from(REWIND_SECONDS) => {
                return refused(format!("save_wav needs the run in the hub's {REWIND_SECONDS} s rewind, and this one runs {length:.1} s"));
            }
            Some(name) => match SaveAs::new(&self.capture_jail_for("replay_voice"), name, save_roles(vocoder)) {
                Ok(save) => Some(save),
                Err(e) => return refused(e),
            },
        };
        let words = vocoder.then(|| {
            let heard = local_output_plan(&self.hear_vocoder());
            let kept = if save.is_some() { "save_wav keeps them in the _vocoder file" } else { "No file will keep them: give save_wav for one" };
            format!("{heard}. {PLAIN_CHORD}. {kept}.")
        });
        let taken = save.as_ref().filter(|s| s.taken(save_roles(vocoder))).map(|s| {
            format!("{} is taken in {}, and no file is replaced: these files get a number, and the result gives their names", s.stem, s.dir.display())
        });
        if let Some(why) = self.window_run_refusal() {
            tracing::warn!(file = %p.file, "replay_voice refused: {why}");
            return fail(why);
        }
        // Asked before the swap: a replay refused while another runs, or while the thread of one
        // whose job is over still ends, leaves the Mic role to it. The hub rechecks
        // analog reservations and replay ownership at the actual swap.
        if let Some(why) = self.take_in_progress().or_else(|| self.run_still_lives()) {
            tracing::warn!(file = %p.file, "replay_voice refused: {why}");
            return fail(format!("{why}. Nothing was started, and the mic input is as it was"));
        }
        if let Err(e) = self.run_free_of_hands(&policy) {
            return fail(format!("{e}. The mic input is as it was"));
        }
        let duration = Duration::from_secs_f64(length);
        let label = name_of(&path);
        let mut mic_return = None;
        if save.is_some() && let Some((input, version)) = self.hub().versioned_input(Role::Synth) {
            match Recording::agent_input(self.hub(), Role::Synth, &input, "replay_voice save_wav") {
                Ok(permit) if permit.source.private() => mic_return = Some((version, permit)),
                Ok(_) => {}
                Err(why) => return refused(why),
            }
        }
        if p.pitch_grid && !self.engine().status().keyboard_notes_seen.held.is_empty() {
            return refused("release the keyboard before a pitch_grid replay".into());
        }
        let origin = match self.check_replay_request() {
            Ok(origin) => origin,
            Err(e) => return refused(e),
        };
        // From here the swap is held: a refusal returns and drops it, which gives the mic back.
        let swap = match MicSwap::start(self.hub(), &label, x, sr) {
            Ok(swap) => swap,
            Err(why) => return fail(why),
        };
        // The replay's own input, though a mic may have taken the role since the swap.
        let reads = match self.policy_can_start_on(&policy, self.principal().is_window(), Some(&swap.input)) {
            Ok(reads) => StartReads {
                origin,
                #[cfg(test)]
                after_launch: self.replay_registered,
                ..reads
            },
            Err(e) => {
                tracing::warn!(file = %label, "replay_voice refused: {e}");
                return fail(format!("{e}. Playback did not start. Any new mic selection stays in place."));
            }
        };
        let admitted = match self.admit(Use::Play(duration)) {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(file = %label, "replay_voice refused: {e}");
                return fail(e);
            }
        };
        let synth_start = save.as_ref().and_then(|_| self.hub().versioned_input(Role::Synth))
            .map(|(s, version)| (version, s.stats()));
        let replay = Replay { swap, center_entry: p.center_entry, pitch_grid: p.pitch_grid, pitch_fall: p.pitch_fall, pitch_lead: p.pitch_lead, synth_start, mic_return, note_trace_ms: p.note_trace_ms, attack_trace_ms: p.attack_trace_ms, file: path, sample_rate: sr, seconds, factory: policy.name().to_string(), sensitivity_db: sensitivity, save, hold_keys, keys_speak: policy.spec().key_voice.is_some() };
        let about = replay.about();
        match self.start_policy_with(Some(&admitted), policy, duration, reads, Some(replay)) {
            Ok(mut v) => {
                v["replay"] = about;
                for (key, said) in [("words", words), ("save_wav", taken)] {
                    if let Some(said) = said {
                        v["replay"][key] = json!(said);
                    }
                }
                v["note"] = json!("Runs for the file's length plus 1 s. Follow progress with get_job or stop with cancel_job. The prior mic or empty slot returns unless a new input was selected.");
                ok(v)
            }
            Err(e) => {
                self.take_back(&admitted);
                tracing::warn!(file = %label, "replay_voice refused: {e}");
                fail(format!("{e}. Any new mic selection stays in place."))
            }
        }
    }
}

/// The inputs a starting policy reads: the mic and the synth's own output, each only when the
/// policy reads it and that input is open. `mic_missing` says why a policy that reads the voice
/// starts without a mic, from its keys alone.
#[derive(Default)]
struct StartReads {
    #[cfg(test)]
    after_launch: Option<fn(&Ps3300McpServer, &str)>,
    origin: Option<(u64, u64)>,
    /// What a kept performance's sentence adds to the keys. Any other goes by the calibration of now.
    sentence: Option<PhraseTuning>,
    instrument: Option<ps3300_audio::call::PrivateInstrument>,
    mic: Option<Arc<HubInput>>,
    mic_missing: Option<String>,
    synth: Option<Arc<HubInput>>,
    permits: Permits,
}

impl Ps3300McpServer {
    /// What a policy needs before it starts, from an agent or the window: the mic if it reads the
    /// voice and its keys do not suffice, the synth's own output if it reads that, multi-channel
    /// mode if it plays notes, the speaker saver, and nothing else playing or running a policy.
    /// Returns the inputs to read; `Err` says what is missing. An agent's hears the live mic only
    /// while the person allows that (`mic_rule`).
    fn policy_can_start(&self, policy: &Policy) -> Result<StartReads, String> {
        self.policy_can_start_on(policy, self.principal().is_window(), None)
    }

    /// [`Self::policy_can_start`] for a mode the person chose in the window.
    fn window_policy_can_start(&self, policy: &Policy) -> Result<StartReads, String> {
        self.policy_can_start_on(policy, true, None)
    }

    /// [`Self::policy_can_start`], for the person or a program, on `replayed` in place of the hub's mic.
    fn policy_can_start_on(&self, policy: &Policy, person: bool, replayed: Option<&Arc<HubInput>>) -> Result<StartReads, String> {
        let reads = self.policy_can_play(policy, person, replayed)?;
        self.synth_is_free()?;
        Ok(reads)
    }

    /// The part of [`Self::policy_can_start_on`] that holds whatever else plays now.
    fn policy_can_play(&self, policy: &Policy, person: bool, replayed: Option<&Arc<HubInput>>) -> Result<StartReads, String> {
        self.call_lets(policy)?;
        if policy.spec().vocoder && !self.hub().input(Role::Synth).is_some_and(|i| i.is_open()) {
            return Err("the vocoder shapes the synth's sound, and the synth's audio input is not open. Choose it in Settings".into());
        }
        let refused = |why: String| {
            tracing::warn!("policy {} refused: {why}", policy.name());
            Err(why)
        };
        let (mut mic_missing, mut permits) = (None, Permits::default());
        let open = replayed.cloned().or_else(|| self.hub().input(Role::Mic)).filter(|i| i.is_open());
        let vocoder = policy.spec().vocoder;
        if let Some(m) = open.as_ref().filter(|_| !person && (policy.needs_voice() || vocoder)) {
            match mic_rule::let_in(self.hub(), Role::Mic, m) {
                Ok(permit) => {
                    permits.vocoder = vocoder.then(|| permit.clone());
                    permits.mic = Some(permit);
                }
                // The vocoder hears the mic by itself, so its keys alone are no way round this.
                Err(why) if policy.keys_suffice() && !vocoder => mic_missing = Some(why),
                Err(why) => return refused(format!("the policy reads the voice, and {why}")),
            }
        }
        // A vocoder starts on an open mic or not at all, so a program's never runs without its permit.
        let mic = if (policy.needs_voice() || vocoder) && mic_missing.is_none() {
            match open {
                Some(m) => policy.needs_voice().then_some(m),
                None if policy.keys_suffice() && !vocoder => {
                    mic_missing = Some(NO_MIC_OPEN.to_string());
                    None
                }
                None => {
                    return Err("the policy reads the voice, and the audio hub has no mic input open. A mic input opens when \
                                the Microphone is chosen in Settings or with --mic-input at launch"
                        .into());
                }
            }
        } else {
            None
        };
        let synth = if policy.needs_synth() {
            match self.hub().input(Role::Synth).filter(|i| i.is_open()) {
                Some(s) => Some(s),
                None => {
                    return Err("the policy reads the synth's own output, and the audio hub has no synth input open. A synth \
                                input opens with --audio-input at launch, or the hub hears nothing of what the synth plays"
                        .into());
                }
            }
        } else {
            None
        };
        if let Some(s) = synth.as_ref().filter(|_| !person) {
            match mic_rule::let_in(self.hub(), Role::Synth, s) {
                Ok(permit) => permits.synth = Some(permit),
                Err(why) => return refused(format!("the policy reads the synth input, which carries the microphone, and {why}")),
            }
        }
        self.notes_reach_every_panel(policy)?;
        if policy.spec().phrase.is_some() && !self.engine().has_edit_buffer() {
            tracing::warn!("policy {} refused: {NO_EDIT_BUFFER_FOR_A_PHRASE}", policy.name());
            return Err(NO_EDIT_BUFFER_FOR_A_PHRASE.into());
        }
        if policy.panel_detune_cents().is_some() && self.engine().pot_law().table() && !self.engine().has_edit_buffer() {
            return Err(format!("the policy detunes the pots: {}", ps3300_midi::engine::NO_EDIT_BUFFER_FOR_POTS));
        }
        if !self.engine().read(|s| s.limiter.speaker_saver) {
            return Err("the speaker saver is off, and a policy runs only under it. Turn it on in the window".into());
        }
        Ok(StartReads { mic, mic_missing, synth, permits, ..Default::default() })
    }

    /// `Err` says what plays, records or is still ending now, which a policy's start waits for.
    pub fn synth_is_free(&self) -> Result<(), String> {
        if let Some(why) = self.take_in_progress() {
            return Err(why);
        }
        if let Some(playing) = playing_by_name(&self.engine().status()) {
            return Err(format!(
                "{playing} is playing, and it rewrites the sound every tick, so the policy's writes would be lost. Wait for \
                 it to end or stop it with stop_trajectory_and_panic"
            ));
        }
        self.run_still_lives().map_or(Ok(()), Err)
    }

    /// `Err` for a policy that plays notes on panels of its choice, on a synth that sounds every note
    /// on all three.
    fn notes_reach_every_panel(&self, policy: &Policy) -> Result<(), String> {
        if !policy.plays_notes() {
            return Ok(());
        }
        self.midi_mode().require_per_panel().map_err(|e| format!("the policy plays notes on CENTER and RIGHT, and each {e}"))
    }

    /// Why no policy starts now, though no job may be running: a run whose job was dropped lives
    /// until its thread ends. It leaves the engine's status before a replay's mic is back, and its
    /// slot after.
    pub(crate) fn run_still_lives(&self) -> Option<String> {
        if let Some(p) = self.engine().policy_status() {
            return Some(format!("policy {} is running, and one runs at a time. Stop it first", p.name));
        }
        if let Some(slot) = self.policies().kept() {
            let state = lock_slot(&slot);
            if !state.ended && state.stop.is_none() && state.ticket.is_some_and(|t| t.is_current(self.engine())) {
                return Some("another policy is starting. Wait for it to end".into());
            }
            return Some("the policy run before this one is still ending, and one runs at a time. Try again in a moment".into());
        }
        // Refuse before replay_voice swaps the mic. Check again under
        // the restore lock after job registration and before setup.
        self.engine().policy_return().0.then(|| ps3300_midi::engine::POLICY_RETURN_PENDING.into())
    }

    /// Start `policy` for the person at the window, for `duration`, or with `None` until it is
    /// stopped: no lease and no governor charge, and agents' calls that play or change the patch
    /// are refused until it stops. The window takes control first. Returns the job id.
    pub fn start_window_policy(&self, policy: Policy, duration: impl Into<Option<Duration>>) -> Result<String, String> {
        let reads = self.window_policy_can_start(&policy)?;
        let v = self.start_policy(None, policy, duration.into(), reads)?;
        Ok(v["job_id"].as_str().unwrap_or_default().to_string())
    }

    /// Why [`Self::start_policy_on`] would refuse `policy` though nothing else played.
    pub(crate) fn could_start_policy_on(&self, policy: &Policy) -> Result<(), String> {
        self.run_free_of_hands(policy)?;
        self.policy_can_play(policy, self.principal().is_window(), None).map(drop)
    }

    /// Start the policy of a kept performance once `lay` has put its sound on the synth: for the
    /// person at the window until it is stopped, or for an agent for `duration`, with the refusals
    /// run_policy has. Nothing is laid when one of them holds. `sentence` is what a kept performance's
    /// sentence adds to the keys ([`StartReads::sentence`]). Returns the job id.
    pub(crate) fn start_policy_on(&self, policy: Policy, sentence: Option<PhraseTuning>, duration: Duration, lay: impl FnOnce()) -> Result<String, String> {
        if let Some(why) = self.window_run_refusal() {
            return Err(why);
        }
        self.run_free_of_hands(&policy)?;
        let reads = StartReads { sentence, ..self.policy_can_start(&policy)? };
        let started = if self.principal().is_window() {
            lay();
            self.start_policy(None, policy, None::<Duration>, reads)
        } else {
            if duration.is_zero() {
                return Err("a run of 0 s ends as it starts: say for how long it should play".into());
            }
            let admitted = self.admit(Use::Play(duration))?;
            lay();
            self.start_policy(Some(&admitted), policy, duration, reads).inspect_err(|_| self.take_back(&admitted))
        };
        let v = started.map_err(|e| format!("{e}. The sound was put on the synth, and Undo takes it off again"))?;
        Ok(v["job_id"].as_str().unwrap_or_default().to_string())
    }

    /// Keep the original gesture across admission, job launch and the first tick.
    pub fn start_window_witness(&self, route: u64, panics: u64) -> Result<String, String> {
        let policy = Policy::false_witness()?;
        let mut reads = self.window_policy_can_start(&policy)?;
        let engine = self.engine();
        if !engine.status().connection.is_connected() || engine.route_generation() != route || engine.panic_count() != panics {
            return Err("check the connection and choose False Witness again".into());
        }
        reads.origin = Some((route, panics));
        let v = self.start_policy(None, policy, None::<Duration>, reads)?;
        Ok(v["job_id"].as_str().unwrap_or_default().to_string())
    }

    /// Stage analog speech uses the microphone as control only. Reserve
    /// Call through restoration. Only a separate click can send the return.
    pub fn start_private_instrument_policy(&self, policy: Policy) -> Result<String, String> {
        let origin = (self.engine().route_generation(), self.engine().panic_count());
        self.start_stage_policy(policy, origin, true)
    }

    /// Keep the route and stop count that the Stage switch saw when ready.
    /// Loading a character or opening an input does not renew that choice.
    pub fn start_stage_policy(&self, policy: Policy, origin: (u64, u64), private_instrument: bool) -> Result<String, String> {
        let mut reads = self.window_policy_can_start(&policy)?;
        let engine = self.engine();
        if !engine.connection_status().is_connected() || engine.route_generation() != origin.0 {
            return Err("The MIDI connection changed. Choose the mode again.".into());
        }
        if engine.panic_count() != origin.1 {
            return Err("PANIC cancelled the pending start. Choose the mode again.".into());
        }
        reads.origin = Some(origin);
        if private_instrument {
            let mic = reads.mic.as_ref().ok_or("Analog speech needs a live microphone.")?;
            reads.instrument = Some(self.hub().private_instrument(mic)?);
        }
        let v = self.start_policy(None, policy, None::<Duration>, reads)?;
        Ok(v["job_id"].as_str().unwrap_or_default().to_string())
    }

    /// Stop the window's run `id` at its runner's next tick, with its restore, for `why` (the
    /// switch turned off, or moved to another mode). The job then reads as stopped, not failed,
    /// with `why` as its result's `stopped`. False when it has already stopped.
    pub fn stop_window_policy(&self, id: &str, why: &str) -> bool {
        // Marked before the flag is set, so the runner cannot end first and read as failed.
        if self.policies().get(id).is_none() || !self.jobs().ask_stop_for(id, why) {
            return false;
        }
        // A tick may already have observed the revocation and retired its slot.
        self.policies().stop(id, why);
        true
    }

    /// Swap the window's run `id` to `policy` at its next tick, as update_policy does, with no
    /// lease asked: the window's sensitivity or one of Vocoder's dials moved. A slider drag leaves
    /// no undo entries: the setup is not applied as an edit, and where a dial changes it the runner
    /// sets it at the swap. The policy is the same mode with other maps, gate and mouth.
    /// `Err` once the run has stopped.
    pub fn update_window_policy(&self, id: &str, policy: Policy) -> Result<(), String> {
        let slot = self.policies().get(id).ok_or("the window's policy has stopped")?;
        let mut state = lock_slot(&slot);
        if let Some(why) = state.closed() {
            return Err(format!("the window's policy {why}"));
        }
        if state.pitch_grid {
            return Err("pitch_grid keeps its original policy".into());
        }
        if state.phrase && policy.spec().phrase.is_none() {
            tracing::warn!(job = %id, "the window's swap to {} was refused: {SENTENCE_STAYS}", policy.name());
            return Err(SENTENCE_STAYS.into());
        }
        if policy.spec().phrase.is_some() && !state.phrase {
            self.notes_reach_every_panel(&policy)?;
        }
        self.call_lets(&policy)?;
        if policy.spec().vocoder && state.vocoder {
            self.hub().vocoder_speaks_as(shape_of(&policy));
        }
        state.swap_in(self.on_this_synth(policy), self.hub());
        Ok(())
    }

    /// Stop the window's run `id` as its hands allow. A saved sentence falls silent at the next tick
    /// and its run ends by itself once no key is down, `LIFT_LIMIT` at the longest, so the synth can
    /// take its exact values back and no held key sounds the patch that returns. Any other run stops
    /// as `stop_window_policy` stops it, which also ends one that waits. False when it has stopped.
    pub fn rest_window_policy(&self, id: &str, why: &str) -> bool {
        let Some(slot) = self.policies().get(id) else { return false };
        let mut state = lock_slot(&slot);
        if !state.phrase {
            drop(state);
            return self.stop_window_policy(id, why);
        }
        if state.ended || !self.jobs().expect_stop(id) {
            return false;
        }
        state.rest = Some(why.to_string());
        true
    }

    /// cancel_job on the policy run `id`, for `who`: its answer once the run has ended by itself, as
    /// it does at its length, so that the values between two MIDI steps go back too, which a PANIC
    /// leaves out. A sentence falls silent at once and waits for the keys (`Rest`). One that waits
    /// already, at its length or for the window's Stop, is waited with and ends for that reason.
    ///
    /// `None` when it is a PANIC's to end: another kind of job, a run cancelled before, one a stop is
    /// ending or whose fields it has put back, and one that has not listened within `HEARS_CANCEL`.
    pub(crate) async fn cancel_policy(&self, id: &str, who: &str) -> Option<Value> {
        let slot = self.policies().get(id)?;
        {
            let mut state = lock_slot(&slot);
            // Over by itself just now, it is still giving the sound back, and a PANIC would cut that off.
            if !state.ended {
                let mine = state.ticket.is_some_and(|t| t.is_current(self.engine()));
                if !mine || state.stop.is_some() || !self.jobs().expect_cancel(id) {
                    return None;
                }
                state.rest.get_or_insert_with(|| format!("cancel_job from {who}"));
            }
        }
        let asked = Instant::now();
        let ended = loop {
            let state = self.job_state(id)?;
            if !matches!(state.as_str(), "running" | "cancelling") {
                break Some(state);
            }
            if asked.elapsed() >= HEARS_CANCEL {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        if ended.is_none() && !lock_slot(&slot).resting {
            tracing::warn!(job = %id, "the policy did not listen to cancel_job within {} ms, so PANIC ends it", HEARS_CANCEL.as_millis());
            return None;
        }
        let note = if ended.is_some() {
            "The run ended by itself and no PANIC was needed. get_job's restored says what went back, and how exactly."
        } else {
            "The sentence is silent. Its run ends once no key is down and no note rings on, about 30 s at the longest, so that \
             the sound goes back exactly and not under a hand. cancel_job once more ends it now with PANIC, which rounds the values between two MIDI steps."
        };
        Some(json!({
            "job_id": id,
            "state": ended.as_deref().unwrap_or("cancelling"),
            "run_ended": ended.is_some(),
            "panic_sent": false,
            "all_notes_off_sent": false,
            "note": note,
        }))
    }

    /// Move the sentence the window's run `id` says, from its next tick on: a dial turned, or asked
    /// to say itself. Moves made between two ticks add up. `Err` for a run that has stopped or says
    /// none, and for a value out of range.
    pub fn move_window_phrase(&self, id: &str, by: PhraseMove) -> Result<(), String> {
        by.check()?;
        let slot = self.policies().get(id).ok_or("the window's policy has stopped")?;
        let mut state = lock_slot(&slot);
        if let Some(why) = state.closed() {
            return Err(format!("the window's policy {why}"));
        }
        if !state.phrase {
            return Err(NO_PHRASE.into());
        }
        state.move_phrase(by);
        Ok(())
    }

    /// The sentence that runs forgets the knobs turned on it on the synth, from its next tick on.
    /// False with none running.
    pub fn sentence_as_it_was(&self) -> bool {
        let Some(slot) = self.policies().kept() else { return false };
        let mut state = lock_slot(&slot);
        let says = state.phrase && !state.ended;
        if says {
            state.move_phrase(PhraseMove { as_it_was: true, ..Default::default() });
        }
        says
    }

    /// Say which `keys` are pressed on screen, for the window's run `id`: from its next tick they
    /// sound and play the policy as the synth's own keys do. All of them each time, and at every
    /// frame while one is down: a key left out is let go, and all are `WINDOW_KEYS_LAST` after the
    /// last word. They end with the run too, whatever ends it. Keys the synth does not have are left
    /// out. False once the run has stopped.
    pub fn window_policy_keys(&self, id: &str, keys: &[u8]) -> bool {
        let Some(slot) = self.policies().get(id) else { return false };
        let mut state = lock_slot(&slot);
        if state.ended {
            return false;
        }
        let keys: Vec<u8> = keys.iter().copied().filter(|k| (cc::NOTE_MIN..=cc::NOTE_MAX).contains(k)).collect();
        state.window_keys = (!keys.is_empty()).then(|| (keys, Instant::now()));
        true
    }

    /// Say how far the window pushes its run `id`, 0 to 1 (`ps3300_core::push`): from its next tick
    /// the mode follows. Said at every frame while it is held; 0 lets go, and so do
    /// `WINDOW_KEYS_LAST` of silence and the end of the run, whatever ends it. What is no number is
    /// 0. False once the run has stopped, and for a policy with no push.
    pub fn window_policy_push(&self, id: &str, push: f32) -> bool {
        let Some(slot) = self.policies().get(id) else { return false };
        let mut state = lock_slot(&slot);
        let Some(does) = state.push.filter(|_| !state.ended) else { return false };
        let push = if push.is_finite() { push.clamp(0.0, 1.0) } else { 0.0 };
        let to = (push > 0.0).then(|| (push, Instant::now()));
        if state.window_push.is_some() != to.is_some() {
            tracing::info!(job = %id, "the window {} its push: {}", if to.is_some() { "began" } else { "let go of" }, does.word);
        }
        state.window_push = to;
        true
    }

    /// Whether the mode that runs now, the window's or an assistant's, reads a microphone.
    pub fn a_run_reads_the_mic(&self) -> bool {
        self.engine().policy_status().is_some() && self.policies().kept().is_some_and(|slot| lock_slot(&slot).mic)
    }

    /// Why the window's run `id` plays from its keys alone, while it reads the voice and has no mic.
    pub fn window_policy_without_mic(&self, id: &str) -> Option<String> {
        lock_slot(&self.policies().get(id)?).mic_missing.clone()
    }

    /// `policy` as it runs on the synth connected: on a single-channel synth a mirror for
    /// multi-channel synths only is dropped (`Policy::on_single_channel`), since the keyboard
    /// already plays every panel there.
    fn on_this_synth(&self, policy: Policy) -> Policy {
        if self.midi_mode().require_per_panel().is_ok() { policy } else { policy.on_single_channel() }
    }

    /// Match as it runs, or Robot, which is a Match: one record a tick for as long as the result is held.
    /// It reads nothing for any other policy and once the run is over.
    pub fn match_look(&self) -> LookWatch<MatchLook> {
        self.policies().match_look.watch()
    }

    /// The state get_job gives job `id` (running, done, failed, cancelled, stopped, ...); `None`
    /// for an id not kept.
    pub fn job_state(&self, id: &str) -> Option<String> {
        self.jobs().get(id)?["state"].as_str().map(str::to_string)
    }

    /// Job `id` as get_job gives it, result included; `None` for an id not kept.
    pub fn job_json(&self, id: &str) -> Option<Value> {
        self.jobs().get(id)
    }

    /// How the window's run `id` ended, once it has: why it stopped, or that it reached its
    /// length. `None` while it runs. A job that is no longer kept has ended too: a window behind
    /// others may first look after the job was forgotten.
    pub fn window_policy_ended(&self, id: &str) -> Option<String> {
        let Some(job) = self.jobs().get(id) else {
            return Some("it ended some time ago, and the log says why".into());
        };
        if matches!(job["state"].as_str(), Some("running" | "cancelling")) {
            return None;
        }
        let stopped = job["result"]["content"]["stopped"].as_str().map(str::to_string);
        Some(stopped.unwrap_or_else(|| "it reached its length".into()))
    }

    /// Refuse an agent's policy that writes a control the person just moved in the window, by a
    /// rule, a switch, its character or its setup, for as long as it would run. One they keep as it
    /// is stays so in the run, and is named.
    fn policy_free_of_hands(&self, policy: &Policy) -> Result<(), String> {
        let what = format!("policy {}", policy.name());
        self.run_controls(&what, |t, cc| policy.may_write(t, cc))?;
        self.runs_free(&what, policy.spec().setup.iter().map(|p| |trial: &mut ps3300_core::state::SynthEngineState| drop(trial.apply_semantic("trial", p))))
    }

    /// [`Self::policy_free_of_hands`] for a run that is about to start, which also sets the pots a
    /// panel_detune_cents names ([`Self::detune_restorable`]): every panel's TEMPERAMENT, and FINE
    /// on a panel with a calibration. A swap by update_policy leaves the pots alone.
    fn run_free_of_hands(&self, policy: &Policy) -> Result<(), String> {
        self.policy_free_of_hands(policy)?;
        if policy.panel_detune_cents().is_none() {
            return Ok(());
        }
        let calibrated = self.corrections().map(|c| c.is_some());
        self.run_controls(&format!("the panel detune of policy {}", policy.name()), |t, cc| match t {
            CcTarget::Panel(p) => panel::TEMPERAMENT.contains(&cc) || (cc == panel::SG_FINE && calibrated[usize::from(p.min(2))]),
            CcTarget::Mixer => false,
        })
    }

    /// Name pitch controls even when a CC would read the same. The MIDI worker
    /// must see the original low bits before the setting goes onto the CC grid.
    /// Ordinary tool edits use resend_pitch. Its raw messages would invalidate
    /// the policy's return and could outlive the run.
    fn policy_grid_fields(&self, setup: &ps3300_core::semantic::PartialSemanticPatch, theirs: bool) -> Vec<(CcTarget, u8)> {
        let engine = self.engine();
        let st = engine.status();
        if self.midi_mode().require_per_panel().is_err() || st.trajectory.is_some()
            || st.midi_playback.is_some() || engine.program_change_pending().is_some() {
            return Vec::new();
        }
        let mut grid = Vec::new();
        for (p, fields) in crate::beat_tools::pitch_fields(setup).iter().enumerate() {
            let target = CcTarget::Panel(p as u8);
            if fields.contains(&"FINE") {
                grid.push((target, panel::SG_FINE));
            }
            if fields.contains(&"TEMPERAMENT") && !engine.pot_law().table() {
                grid.extend(panel::TEMPERAMENT.map(|cc| (target, cc)));
            }
        }
        if !grid.is_empty() {
            let held = engine.read(|s| hand_hold::left_by_a_run(theirs, s));
            grid.retain(|&(t, cc)| !held.iter().any(|h| h.target == t && h.cc == cc));
        }
        grid
    }

    /// Apply a policy's setup and note what it moved in the run's restore (`ticket`), so it goes
    /// back with the outputs. Returns the speaker saver's warnings, or `None`, with nothing written,
    /// once a stop has put the run's fields back: the write and that check are one step
    /// (`Engine::write_restorable`), so no PANIC falls between them. It makes no undo step: the
    /// player's own sound is as it was, and a step would take away what Redo holds. `theirs` says
    /// that the person started the run in the window, which settles whose controls it leaves
    /// ([`hand_hold::beside_hands_of_a_run`]).
    fn setup_restorable(&self, ticket: RestoreTicket, setup: Option<&ps3300_core::semantic::PartialSemanticPatch>, theirs: bool) -> Option<Vec<String>> {
        let engine = self.engine();
        let Some(setup) = setup else { return engine.write_restorable(ticket, &[], &[]) };
        let (ccs, mut warnings, held) = self.run_ccs(setup, theirs);
        warnings.extend(engine.write_restorable(ticket, &ccs, &[])?);
        self.held_back(&held);
        Some(warnings)
    }

    /// What `setup` comes to as a run's own writes, tried on a copy beside the person's hands: every
    /// control it moves, and the pitch controls it names at the reading they have
    /// ([`Self::policy_grid_fields`]). With it the speaker saver's warnings and what was left alone.
    fn run_ccs(&self, setup: &ps3300_core::semantic::PartialSemanticPatch, theirs: bool) -> (Vec<(CcTarget, u8, u8)>, Vec<String>, HeldBack) {
        let mut trial = self.engine().read(|s| s.run_trial());
        let before = trial.live_patch.clone();
        let (made, held) = hand_hold::beside_hands_of_a_run(theirs, &mut trial, |trial| trial.apply_semantic("tried on a copy", setup));
        let mut ccs: Vec<(CcTarget, u8, u8)> = trial.live_patch.diff(&before).collect();
        for (target, cc) in self.policy_grid_fields(setup, theirs) {
            let value = trial.live_patch.get(target, cc);
            if value == before.get(target, cc) {
                ccs.push((target, cc, value));
            }
        }
        (ccs, made.warnings, held)
    }

    /// Set every TEMPERAMENT pot of panel p to sound `cents[p]` from equal temperament, and note
    /// what it moved in the run's restore (`ticket`). `label` names it in the log.
    /// Each panel is planned as set_microtuning plans cents to sound (`scala::plan_pots` through
    /// the panel's pot law, with its calibration when one is in use and the law can read it, which
    /// also sets FINE). Under a measured pot law table the pots go by 41h dump at their 10-bit
    /// values and the restore keeps those values from before; under the curve they go by CC with
    /// the other fields. The write and its note in the restore are one step (`Engine::for_run`),
    /// and once a stop has put the run's fields back nothing is written. Returns what was planned.
    ///
    /// The run was refused with a pot just moved in the window, so one held here was moved since or
    /// is kept as it is. A dump carries a panel's 12 pots together, so that panel is left out whole.
    fn detune_restorable(&self, ticket: RestoreTicket, cents: [f32; 3], label: &str, theirs: bool) -> Value {
        let engine = self.engine();
        let laws = engine.pot_law();
        let mut held = engine.read(|s| hand_hold::left_by_a_run(theirs, s));
        held.retain(|h| h.target != CcTarget::Mixer && panel::TEMPERAMENT.contains(&h.cc));
        let free = |p: &usize| !held.iter().any(|h| h.target == CcTarget::Panel(*p as u8));
        let plans: Vec<(usize, ps3300_core::scala::PotPlan, bool)> = (0..3)
            .filter(free)
            .map(|p| {
                let cal = self.correction_for(p).filter(|_| crate::server::calibrations_readable(self, &[p], laws, label).is_ok());
                (p, ps3300_core::scala::plan_pots(laws.for_panel(p), &[cents[p]; 12], true, cal.as_ref().map(|c| &c.0)), cal.is_some())
            })
            .collect();
        let partial = crate::server::tuning_patch(plans.iter().map(|(p, plan, _)| (*p, plan)));
        let pots: Vec<(usize, [u16; 12])> = plans.iter().map(|(p, plan, _)| (*p, crate::server::ten_bit_pots(&plan.temperament_cents))).collect();
        self.held_back(&HeldBack { controls: held, warnings: Vec::new() });
        // write_pots names the pots already. Include the calibration's FINE
        // under the same restore ticket, including a same-CC adjustment.
        let (ccs, _, held) = self.run_ccs(&partial, theirs);
        let pots_by = match engine.for_run(ticket).write_pots(&pots, &ccs) {
            Some((_, sent)) => {
                self.held_back(&held);
                sent.map_or_else(|e| format!("CC, 7-bit: {e}"), |_| "41h dump, 10-bit".to_string())
            }
            None => {
                tracing::warn!("{label}: the run was stopped before its pots were set, so they are left as they are");
                "not set: the run was stopped first".to_string()
            }
        };
        json!({
            "cents_to_sound": cents,
            "pots_by": pots_by,
            "panels": plans.iter().map(|(p, plan, calibrated)| json!({
                "panel": p + 1,
                "calibrated": calibrated,
                "pots_cents_sent": plan.temperament_cents,
                "fine_cents": plan.fine_cents,
                "clamped": plan.clamped,
                "extrapolated": plan.extrapolated,
            })).collect::<Vec<_>>(),
        })
    }

    /// Where Vocoder is heard on this computer, by the settings as they change. A server with no
    /// settings (a test's) plays nothing.
    fn hear_vocoder(&self) -> Hear {
        let home = crate::settings_tools::home_of(self.engine());
        let devices = home.as_ref().map_or_else(CallDevices::system, |h| h.call_devices());
        let running = move || home.as_ref().map(|h| h.running());
        let on = running.clone();
        Hear {
            devices,
            on: Box::new(move || on().is_some_and(|s| s.hear_vocoder)),
            output: Box::new(move || running()?.vocoder_output),
        }
    }

    /// The vocoder of `policy` for a run, with its mouth; none when it has none. It reads `voice`,
    /// a replay's, or the hub's microphone.
    fn vocoder_for(&self, policy: &Policy, voice: Option<Arc<HubInput>>) -> Result<Option<VocoderOn>, String> {
        if !policy.spec().vocoder {
            return Ok(None);
        }
        let on = self.hub().start_vocoder_on(self.hear_vocoder(), voice)?;
        on.speak_as(shape_of(policy));
        Ok(Some(on))
    }

    /// Launch a policy run that `admitted` cleared, or, with `None`, one the person started from
    /// the window (no lease, no charge). The setup edit is applied only once the job is on the
    /// list, and the runner waits for it, so a launch refused after admit (a direct recording or
    /// another job started since `take_in_progress`) changes nothing and, through
    /// `launch_admitted_job`, charges nothing.
    fn start_policy(
        &self,
        admitted: Option<&Admitted>,
        policy: Policy,
        duration: impl Into<Option<Duration>>,
        reads: StartReads,
    ) -> Result<Value, String> {
        self.start_policy_with(admitted, policy, duration, reads, None)
    }

    /// Put what the run in `slot` plays in tune with this synth, now that its setup is laid, or leave it to
    /// what a performance was `kept` with. Returns in words what a kept sound goes by, or None while the run
    /// has none.
    fn tune_run(&self, slot: &Slot, name: &str, kept: Option<PhraseTuning>) -> Option<String> {
        let (tuning, says) = match kept {
            Some(kept) => (kept, crate::performance_tools::tuned_as_kept(&kept)),
            None => {
                let (keys, says) = self.keys_now();
                (PhraseTuning { keys, ..Default::default() }, says)
            }
        };
        let mut slot = lock_slot(slot);
        slot.tuning = tuning;
        slot.played.tuned(tuning);
        slot.tuned.clone_from(&says);
        let says = slot.phrase.then_some(says)?;
        tracing::info!("policy {name}: {says}");
        Some(says)
    }

    /// `start_policy`, with a replay_voice run's swapped mic held by the run. Its take starts
    /// playing when the runner has prepared its readers.
    fn start_policy_with(
        &self,
        admitted: Option<&Admitted>,
        policy: Policy,
        duration: impl Into<Option<Duration>>,
        reads: StartReads,
        replay: Option<Replay>,
    ) -> Result<Value, String> {
        let duration = duration.into();
        let sentence = reads.sentence;
        #[cfg(test)]
        let after_launch = reads.after_launch;
        let StartReads { mic, mic_missing, synth, permits, instrument, origin, .. } = reads;
        let begun = (policy.clone(), crate::performance_tools::temporary(&policy, instrument.is_some()));
        let policy = self.on_this_synth(policy);
        let replaying = replay.is_some();
        let setup = policy.spec().setup.clone().filter(|s| !s.is_empty());
        let plan = self.plan_here(&policy);
        let name = policy.name().to_string();
        let detune = policy.panel_detune_cents();
        let slot = new_slot(mic.is_some(), synth.is_some());
        let pitch_grid = replay.as_ref().is_some_and(|r| r.pitch_grid);
        lock_slot(&slot).pitch_grid = pitch_grid;
        let live = Arc::new(Mutex::new(json!({ "policy": name, "note": "starting" })));
        let (go, wait) = std::sync::mpsc::channel();
        lock_slot(&slot).vocoder = policy.spec().vocoder;
        lock_slot(&slot).push = policy.push();
        lock_slot(&slot).phrase = policy.spec().phrase.is_some();
        lock_slot(&slot).gesture = policy.spec().gesture.as_ref().map(|_| GestureMove::default());
        lock_slot(&slot).mic_missing = mic_missing.clone();
        lock_slot(&slot).program = admitted.is_some();
        // A launch refused below drops it with the job.
        let vocoder = self.vocoder_for(&policy, replay.as_ref().map(|r| r.swap.input.clone()))?;
        // A sentence on a synth that went away has no patch there and no one to hear it, so it holds to
        // the connection too. Any other run goes on and is heard once the synth is back.
        let holds = instrument.is_some() || policy.spec().phrase.is_some();
        let run = PolicyRun {
            job: self.for_job(),
            guarded_route: origin.map(|o| o.0).or_else(|| holds.then(|| self.engine().route_generation())),
            returns_skipped: self.engine().policy_return().1,
            policy,
            duration,
            mic: mic.clone(),
            synth: synth.clone(),
            permits,
            panics: origin.map_or_else(|| self.engine().panic_count(), |o| o.1),
            made_ms: unix_ms(),
            slot: slot.clone(),
            live: live.clone(),
            go: wait,
            from_window: admitted.is_none(),
            replay_feed: replay.as_ref().map(|r| ReplayFeed::new(&r.swap)),
            pitch_grid,
            pitch_fall: replay.as_ref().is_some_and(|r| r.pitch_fall),
            pitch_lead: replay.as_ref().is_some_and(|r| r.pitch_lead),
            center_entry: replay.as_ref().and_then(|r| r.center_entry),
            note_trace: replay.as_ref().and_then(|r| r.note_trace_ms.map(|from| note_trace::Trace::new(from, &r.swap))),
            attack_trace: replay.as_ref().and_then(|r| r.attack_trace_ms.map(|from| attack_trace::Trace::new(from, r.sample_rate, self.engine()))),
            hold_keys: replay.as_ref().map(|x| x.hold_keys.clone()).unwrap_or_default(),
        };
        use ps3300_midi::operation::Operation;
        let op = Operation::new(run.panics);
        if let Some(route) = run.guarded_route {
            op.bind_route(route);
        }
        let vocoder = vocoder.map(|on| RunVocoder::new(run.job.clone(), on));
        let end = RunEnd { job: run.job.clone(), slot: slot.clone(), instrument, replay, vocoder, over: false };
        let call: JobFuture = Box::pin(run_policy_job(run, end));
        let id = match (admitted, duration) {
            (Some(a), Some(d)) => self.launch_admitted_job_with(a, "run_policy", d, call, Some(live), op.clone())?,
            // Only the person's run has no length: an agent's is charged and capped by it.
            (Some(_), None) => return Err("an agent's policy run needs a length. Nothing was started".into()),
            (None, _) => self.launch_window_job_with("run_policy", duration, call, Some(live), op.clone())?,
        };
        // Armed on the patch before the setup, so the setup goes back with the outputs, and before
        // the slot is kept, so update_policy finds no run whose setup nothing would put back.
        #[cfg(test)]
        if let Some(f) = after_launch { f(self, &id); }
        // Registration can wait for the job table. Until this handoff a
        // caller lost during admission must not arm setup or start notes.
        // Afterwards the independent job has its own Operation and cancel_job.
        self.check_replay_request()?;
        // The job is visible and cancellable. If already stopped, dropping
        // the sender lets RunEnd finish without arming a new restore slot.
        Operation::enter(Some(op.clone()), || Operation::check(self.engine())).inspect_err(|why| {
            tracing::warn!(job = %id, "policy {name} stopped before setup: {why}");
        })?;
        if pitch_grid && !self.engine().status().keyboard_notes_seen.held.is_empty() {
            return Err("a key took over before pitch grid setup".into());
        }
        let ticket = Operation::enter(Some(op.clone()), || self.engine().try_arm_policy_restore())?;
        lock_slot(&slot).ticket = Some(ticket);
        lock_slot(&slot).sounds = self.engine().read(|s| s.sounds_replaced());
        lock_slot(&slot).played = self.policies().played.begins(begun.0, begun.1);
        self.policies().insert(&id, slot.clone());
        // Every run plays under the level guard until its loop ends (its length, any stop above, a
        // panic): an agent's, and the window's Stage run, which can sound for hours. Armed
        // before the setup and the run, so their first moment is watched; a run that never begins
        // ends its slot, and the watch with it.
        let running = slot.clone();
        let level_guard = self.guard_sound(GuardPolicy::EXPLORATION, &format!("run_policy {name}"), move || !lock_slot(&running).ended);
        let (warnings, detuned) = Operation::enter(Some(op), || {
            let theirs = admitted.is_none();
            let warnings = self.setup_restorable(ticket, setup.as_ref(), theirs);
            let detuned = detune.filter(|_| warnings.is_some()).map(|c| self.detune_restorable(ticket, c, &format!("Policy {name}: panel detune"), theirs));
            (warnings, detuned)
        });
        // Stopped already (a PANIC, a playback): nothing is written, and the loop ends at its first
        // look and says why.
        let stopped = warnings.is_none();
        if stopped {
            tracing::warn!(job = %id, "policy {name} was stopped as it started: its setup was not applied");
        }
        let in_tune = self.tune_run(&slot, &name, sentence);
        let_go(self, &slot, &go, ticket, &name)?;
        tracing::info!(job = %id, policy = %name, window = admitted.is_none(), replay = replaying, "policy run started");
        if let Some(why) = &mic_missing {
            tracing::warn!(job = %id, "policy {name} started from its keys alone: {why}");
        }
        Ok(json!({
            "job_id": id,
            "policy": name,
            "plan": plan,
            "duration_s": duration.map(|d| d.as_secs_f64()),
            "mic": mic.map(|m| json!({ "device": m.device, "channel": m.channel + 1, "sample_rate": m.sample_rate })),
            "mic_missing": mic_missing,
            "synth_input": synth.map(|s| json!({ "device": s.device, "channel": s.channel + 1, "sample_rate": s.sample_rate })),
            "setup": setup.is_some() && !stopped,
            "panel_detune": detuned,
            "safety_warnings": warnings.unwrap_or_default(),
            "level_guard": level_guard,
            "tuning": in_tune,
            "note": if pitch_grid {
                "Runs with fixed pitch tracking. get_job shows it live. cancel_job stops it."
            } else {
                "Runs on its own. get_job shows it live; update_policy swaps it; cancel_job stops it."
            },
        }))
    }
}

// The MCP safety checks scan the production source up to the first test module.
#[cfg(test)]
mod replay_cursor;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits as Budget;
    use ps3300_audio::{AudioHub, fixtures, wav};
    use ps3300_core::cc::{mixer, panel};
    use ps3300_core::codec::unit_to_cc;
    use ps3300_core::curves;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Claimant, Engine, EngineConfig, FakeSynth};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};

    mod gesture;
    mod keys;
    mod mic_rule;
    mod phrase;
    mod replay_admission;
    mod right_balance;
    mod under_mixer;
    mod phrase_character;

    #[test]
    fn linked_center_uses_the_live_vowel_and_changes_the_pair_together() {
        let spec: PolicySpec = serde_json::from_str(include_str!("../../../scripts/measure/probes/linked-center.json")).unwrap();
        let policy = Policy::new(spec).unwrap();
        let mut runner = Runner::new(policy);
        let mut live = HardwarePatch::default();
        for rate in [16000, 44100, 48000, 192000] {
            let reader = ps3300_audio::voice::LiveVoice::new(rate, -54.);
            for (i, (ratio, expected)) in [
                (0.1, [72, 74, 89]), (0.55, [72, 77, 84]), (2.0, [72, 82, 82]), (0.1, [72, 74, 89])
            ].into_iter().enumerate() {
                let samples: Vec<_> = (0..rate / 8).map(|k| {
                    let t = 2. * std::f32::consts::PI * 270. * k as f32 / rate as f32;
                    0.14 * (t.sin() + 0.5 * ((4. * t).sin() + ratio * (7. * t).sin()))
                }).collect();
                let frame = reader.read(&samples);
                let mut inputs = PolicyInputs::default();
                voice_inputs(&frame, vec![-20., -30., -60.], &mut inputs);
                let mut sent = Vec::new();
                let t = runner.ticks() as f64 * 0.06;
                for w in runner.tick(t, &inputs, &live) {
                    if w.target == CcTarget::Panel(1) && (51..=53).contains(&w.cc) {
                        sent.push(w.cc);
                    }
                    live.set(w.target, w.cc, w.value);
                }
                assert_eq!([51, 52, 53].map(|cc| live.get(CcTarget::Panel(1), cc)), expected, "{rate} {ratio}");
                if i > 0 {
                    assert_eq!(sent, [52, 53]);
                }
            }
        }
    }

    #[test]
    fn live_vowel_balance_is_level_invariant_and_absent_below_the_gate() {
        let reader = ps3300_audio::voice::LiveVoice::new(48000, -54.);
        for gain in [0.1, 0.02, 0.00001] {
            let samples: Vec<_> = (0..6000).map(|k| {
                let t = 2. * std::f32::consts::PI * 270. * k as f32 / 48000.;
                gain * (t.sin() + 0.6 * (4. * t).sin() + 0.3 * (7. * t).sin())
            }).collect();
            let frame = serde_json::to_value(reader.read(&samples)).unwrap();
            if gain > 0.001 {
                assert!((frame["vowel_balance_db"].as_f64().unwrap() + 6.02).abs() < 0.2);
            } else {
                assert!(frame["vowel_balance_db"].is_null());
            }
        }
    }

    #[test]
    fn upper_peak_drives_center_even_when_the_formant_stays_put() {
        let mut spec: PolicySpec = serde_json::from_str(include_str!("../../ps3300-app/src/app/stage_switch/harmonics.json")).unwrap();
        let rule = spec.rules.iter_mut().find(|r| r.id == "r2_2").unwrap();
        rule.input = serde_json::from_str("\"voice_upper_peak_hz\"").unwrap();
        let policy = Policy::new(spec).unwrap();
        assert!(policy.needs_voice());
        let mut runner = Runner::new(policy);
        let mut live = HardwarePatch::default();
        let mut inputs = PolicyInputs::default();
        let mut middle = Vec::new();
        for (k, peak) in [Some(1700.), None, Some(1360.)].into_iter().enumerate() {
            let f = LiveVoiceFrame { midi: Some(64.55), level_dbfs: -25., f2_hz: Some(1050.), upper_peak_hz: peak, ..Default::default() };
            voice_inputs(&f, vec![-30., -36., -64.], &mut inputs);
            let time = 0.1 * (k + 1) as f64;
            inputs.time_s = time;
            for w in runner.tick(time, &inputs, &live) {
                live.set(w.target, w.cc, w.value);
            }
            middle.push(live.get(CcTarget::Panel(1), panel::RESO_2));
        }
        assert_eq!(middle[0], middle[1]);
        assert!(middle[0] > middle[2], "{middle:?}");
    }

    /// A call run just before each tick's write in the run of the policy with this name. Each
    /// test that sets one uses a policy name of its own, so parallel tests do not meet here.
    type BeforeWrite = Arc<dyn Fn() + Send + Sync>;
    static BEFORE_WRITE: Mutex<Vec<(String, BeforeWrite)>> = Mutex::new(Vec::new());

    /// Called by `run_blocking` before each tick's write: runs the call set for `policy`, if any.
    pub(super) fn before_write(policy: &str) {
        let call = BEFORE_WRITE.lock().ok().and_then(|calls| calls.iter().find(|(name, _)| name == policy).map(|(_, f)| f.clone()));
        if let Some(f) = call {
            f();
        }
    }

    /// A server on a fake synth and a hub whose mic input plays `voice` (looping) at its sample
    /// rate, in 160-sample buffers, until dropped.
    struct Rig {
        server: Ps3300McpServer,
        fake: FakeSynth,
        dir: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str, voice: Option<(Vec<f32>, u32)>) -> Rig {
        rig_with(tag, voice, |_| {})
    }

    fn rig_with(tag: &str, voice: Option<(Vec<f32>, u32)>, config: impl FnOnce(&mut EngineConfig)) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("policy-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = FakeSynth::new();
        let mut c = EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() };
        config(&mut c);
        let engine = Engine::start(c);
        let hub = Arc::new(AudioHub::new());
        // As at every launch of the app. No sentence starts into an open Call.
        hub.set_call_private(true);
        let stop = Arc::new(AtomicBool::new(false));
        if let Some((x, sr)) = voice {
            let (input, mut w) = HubInput::synthetic("Test Mic", 0, sr);
            w.push(&x[..160]);
            hub.insert(Role::Mic, input);
            // The calls of these tests come from a program, and most of them are about what it hears.
            hub.agent_record_mic.set_from_window(true);
            let flag = stop.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let mut pushed = 160usize;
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
        }
        let server = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub);
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        Rig { server, fake, dir, stop }
    }

    /// Vocoder's sound is on the hub while the run goes and gone with it, and a running job is not
    /// swapped between a policy with one and a policy without. With no synth input it is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_vocoder_lasts_as_long_as_its_run() {
        let r = rig("vocoder", Some((vec![0.1; 1600], 16_000)));
        let s = &r.server;
        let start = || s.run_policy(run(json!({"factory": "vocoder", "duration_s": 30})));
        let no = text(&start().await.unwrap());
        assert!(no.contains("synth's audio input is not open"), "{no}");
        let (synth, mut w) = HubInput::synthetic("synth", 0, 16_000);
        w.push(&[0.0; 160]);
        s.hub().insert(Role::Synth, synth);
        let v = body(&start().await.unwrap());
        let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
        assert!(s.hub().vocoded().is_some());
        let swap = json!({"job_id": id, "factory": "match"});
        let no = text(&s.update_policy(Parameters(serde_json::from_value(swap).unwrap())).await.unwrap());
        assert!(no.contains("differ in vocoder"), "{no}");
        s.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while s.hub().vocoded().is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(s.hub().vocoded().is_none(), "PANIC ends the run and its vocoder");
    }

    /// A Match run on the "ah" fixture is shown while it goes, with the resonators the patch has, and
    /// a PANIC ends the record with the run.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_match_run_is_shown_until_it_ends() {
        let r = rig("match-look", Some(vowel_fixture()));
        let s = &r.server;
        let watch = s.match_look();
        assert_eq!(watch.read(), None);
        s.run_policy(run(json!({"factory": "match", "duration_s": 30}))).await.unwrap();
        let resonators = || {
            let live = s.engine().live_patch();
            [0, 1, 2].map(|p| [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| ps3300_core::codec::cc_to_unit(live.get(CcTarget::Panel(p), cc))))
        };
        let shown = |l: MatchLook| l.heard.is_some() && l.sent.bands.is_some() && l.sent.resonators == resonators();
        let until = Instant::now() + Duration::from_secs(10);
        while !watch.read().is_some_and(shown) {
            assert!(Instant::now() < until, "{:?} with {:?}", watch.read(), resonators());
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        s.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while watch.read().is_some() {
            assert!(Instant::now() < until, "{:?} after the run", watch.read());
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    }

    /// The "ah" fixture sung 12 dB under Sing's voice gate, in notes of 0.8 s with 0.4 s between:
    /// silent at first, and playing a chord for every note once the run has learned the voice.
    /// Seen failing with the runner's trim not given to the reader.
    #[test]
    fn a_voice_too_quiet_for_the_gate_is_learned_and_then_played() {
        let (ah, sr) = vowel_fixture();
        let spec = policy::sing_mode(policy::STAGE_SENSITIVITY_DB);
        let gate = Policy::new(spec.clone()).unwrap().voice_gate_dbfs();
        let note = &ah[..(ah.len()).min(sr as usize * 8 / 10)];
        let mut reader = LiveVoice::new(sr, gate);
        let n = reader.window_len();
        reader.set_trim_db(0.0);
        let mid = (note.len() - n) / 2;
        let g = 10f32.powf((gate - 12.0 - reader.read(&note[mid..mid + n]).level_dbfs) / 20.0);
        let mut x = Vec::new();
        for _ in 0..12 {
            x.extend(note.iter().map(|v| v * g));
            x.extend(std::iter::repeat_n(0.0, sr as usize * 4 / 10));
        }
        let starts: Vec<f64> = {
            let trace = replay_offline(&x, sr, spec);
            chord_starts(&trace).into_iter().map(|i| trace[i].t).collect()
        };
        let each = (note.len() + sr as usize * 4 / 10) as f64 / f64::from(sr);
        assert!(starts.iter().all(|&t| t > each), "nothing on the first note: {starts:?}");
        for k in 7..12 {
            let (a, b) = (f64::from(k) * each, f64::from(k + 1) * each);
            assert_eq!(starts.iter().filter(|&&t| t >= a && t < b).count(), 1, "note {k}: {starts:?}");
        }
    }

    /// The synth counts as in the mic while it plays and for `SYNTH_TAIL` after, unless the
    /// canceller has found it well under the voice. Seen failing with the tail at 0.
    #[test]
    fn nothing_is_learned_while_the_synth_may_be_in_the_mic() {
        let (mut s, t0) = (SynthInMic::default(), Instant::now());
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert!(!s.read(at(0), None, false, None));
        assert!(s.read(at(10), None, true, None));
        assert!(s.read(at(500), None, false, None), "the room still rings");
        let echo = |db| Some(EchoStatus { against_voice_db: db, removing_pct: 100 });
        assert!(!s.read(at(510), None, false, echo(-30.0)), "in headphones");
        assert!(s.read(at(520), None, false, echo(-5.0)));
        assert!(!s.read(at(1500), None, false, None));
    }

    /// A figure open over a live run reads a record of each tick, its bar at a FINE that went to the
    /// synth on a note that did; a PANIC ends the record with the run, and the next run fills it
    /// again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_figure_reads_the_run_and_ends_with_it() {
        use ps3300_core::run_tick::{Figure, SingTick};
        // Sing's pots go in a dump, which is built on the synth's own edit buffer.
        let r = rig("figure", Some(vowel_fixture()));
        let s = &r.server;
        r.fake.set_edit_buffer(ps3300_midi::ProgramImage::from_patch(&Default::default()));
        s.engine().request_current_dump();
        let until = Instant::now() + Duration::from_secs(5);
        while !s.engine().has_edit_buffer() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let ticks = s.engine().run_ticks();
        let watch = ticks.watch();
        assert!(watch.read().is_none(), "no run yet");
        let fine_before = s.engine().live_patch().get(CcTarget::Panel(0), panel::SG_FINE);
        let sing = |f: &Figure| match f {
            Figure::Sing(t) => Some(*t),
            _ => None,
        };
        for turn in 0..2 {
            let started = body(&s.run_policy(run(json!({"factory": "sing", "duration_s": 60}))).await.unwrap());
            // A loaded machine misses ticks, so this asks for fewer than a trail holds.
            let full = |v: &ps3300_midi::RunView| v.back().count() >= 10 && v.back().all(|(_, f)| sing(f).is_some_and(|t| t.sounds && t.voice.is_some()));
            let until = Instant::now() + Duration::from_secs(30);
            let view = loop {
                if let Some(v) = watch.read().filter(|v| full(v)) {
                    break v;
                }
                assert!(Instant::now() < until, "turn {turn}: {:?}", watch.read().map(|v| *v.now()));
                tokio::time::sleep(Duration::from_millis(5)).await;
            };
            let sent = r.fake.received();
            let left = |status: u8, num: Option<u8>| sent.iter().filter(move |m| m.len() == 3 && m[0] == status && num.is_none_or(|n| m[1] == n)).map(|m| (m[1], m[2])).collect::<Vec<_>>();
            let fines: Vec<f32> = left(0xB0, Some(panel::SG_FINE)).into_iter().map(|(_, v)| v).chain([fine_before]).map(|v| ps3300_core::codec::cc_to_bipolar(v, 100.0)).collect();
            for t in view.back().filter_map(|(_, f)| sing(f)) {
                let SingTick { note: Some(note), .. } = t else { panic!("{t:?}") };
                let went = left(0x90, None).iter().any(|&(k, _)| fines.iter().any(|f| ((note - f32::from(k) - f / 100.0 + 6.0).rem_euclid(12.0) - 6.0).abs() < 2e-3));
                assert!(went, "{note} is no note and FINE the synth was sent");
            }
            s.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
            let until = Instant::now() + Duration::from_secs(5);
            while watch.read().is_some() && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert!(watch.read().is_none(), "a PANIC leaves the figure lit");
            // The job closes after its records do, and the next one waits for it.
            ended(s, started["job_id"].as_str().unwrap()).await;
        }
    }

    /// Two saves on the way leave the newer one on disk, whole, and a save of what the file holds
    /// writes nothing: a run that waits for hours does not write every 10 s. Seen failing with the
    /// comparison taken out of `Keeper::keep`: 3 writes, not 2.
    #[test]
    fn the_newest_profile_a_run_keeps_is_the_one_left() {
        let dir = std::env::temp_dir().join(format!("ps3300-voice-keeper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mic-ch1.json");
        let of = |trim_db: f64| {
            let mut r = Runner::new(Policy::new(policy::sing_mode(0.0)).unwrap());
            let mut p = r.voice_profile(None).unwrap_or_default();
            p.habits = Some(policy::VoiceHabits { trim_db, ..Default::default() });
            r.start_from_voice(&p);
            p
        };
        let mut k = Keeper::default();
        for db in [3.0, 9.0, 9.0] {
            k.keep(&path, Some(of(db)));
        }
        k.finish();
        assert_eq!(k.writes, 2, "the same profile again is not written again");
        let left: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(left["habits"]["trim_db"], 9.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The golden "ah" fixture, read from its checked-in file.
    fn vowel_fixture() -> (Vec<f32>, u32) {
        wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap()
    }

    fn run(v: Value) -> Parameters<RunPolicyParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn text(r: &CallToolResult) -> String {
        r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default()
    }

    fn body(r: &CallToolResult) -> Value {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        serde_json::from_str(&text(r)).unwrap()
    }

    async fn ended(s: &Ps3300McpServer, id: &str) -> Value {
        for _ in 0..600 {
            let v = s.jobs().get(id).unwrap();
            if !matches!(v["state"].as_str(), Some("running" | "cancelling")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{id} never ended: {}", s.jobs().get(id).unwrap());
    }

    /// Control changes the fake synth got after `since`, as (time, channel, cc, value).
    fn ccs_after(fake: &FakeSynth, since: Instant) -> Vec<(Instant, u8, u8, u8)> {
        fake.received_timed()
            .into_iter()
            .filter(|(at, m)| *at >= since && m.len() == 3 && m[0] & 0xF0 == 0xB0)
            .map(|(at, m)| (at, m[0] & 0x0F, m[1], m[2]))
            .collect()
    }

    /// The talkbox on the golden "ah": every panel's three bands reach the knobs the band laws
    /// give for the fixture's formants (within one step), the mixer volumes move, no output sends
    /// faster than its rule allows, and the report times the pipeline.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_talkbox_speaks_the_vowel_fixture_through_every_panel() {
        let r = rig("talkbox", Some(vowel_fixture()));
        let s = &r.server;
        let started = Instant::now();
        let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 1.5}))).await.unwrap());
        assert_eq!(v["plan"]["outputs"], 25, "{v:#}");
        assert_eq!(s.engine().read(|st| st.history.recent_labels(1)), Vec::<String>::new(), "a run makes no undo step");
        // The window's Stage Mode reads the run, its timed latency included, while it runs.
        tokio::time::sleep(Duration::from_millis(700)).await;
        let stage = s.engine().policy_status().expect("the running policy is shown");
        assert_eq!((stage.name.as_str(), stage.duration_ms), ("talkbox", Some(1500)));
        assert!(stage.latency_samples > 0 && stage.pipeline_median_ms.is_some() && stage.estimate_voice_to_synth_ms.is_some(), "{stage:?}");
        // The wire as the run nears its end, before the restore sends the fields back.
        tokio::time::sleep(Duration::from_millis(1300).saturating_sub(started.elapsed())).await;
        let ccs = ccs_after(&r.fake, started);
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(s.engine().policy_status().is_none(), "cleared when the run ends");
        assert_eq!(job["state"], "done", "{job:#}");
        let rep = &job["result"]["content"];
        for (band, cc) in [panel::RESO_1, panel::RESO_2, panel::RESO_3].into_iter().enumerate() {
            let want = i32::from(unit_to_cc(curves::RESO[band].inverse(f64::from(ps3300_audio::voice::synthetic::AH[band].0)).knob as f32));
            for ch in 0..3u8 {
                let last = ccs.iter().rev().find(|c| c.1 == ch && c.2 == cc).map(|c| i32::from(c.3));
                assert!(last.is_some_and(|l| (l - want).abs() <= 1), "band {} panel {}: {last:?} for {want}\n{rep:#}", band + 1, ch + 1);
            }
        }
        for p in 0..3 {
            assert!(ccs.iter().any(|c| c.1 == 0 && c.2 == mixer::CH_VOLUME[p]), "volume {p} moved");
        }
        // Rate: the runner's writes are spaced by the rule; the worker's own 10 ms clock can bring
        // two of them closer on the wire, so the wire is held to the count in any 200 ms.
        for (cc, hz) in [(panel::RESO_1, 50.0), (panel::RESO_2, 50.0), (mixer::CH_VOLUME[0], 100.0)] {
            let times: Vec<Instant> = ccs.iter().filter(|c| c.1 == 0 && c.2 == cc).map(|c| c.0).collect();
            let most = times.iter().map(|&t0| times.iter().filter(|&&t| t >= t0 && t < t0 + Duration::from_millis(200)).count()).max().unwrap_or(0);
            assert!(most as f64 <= hz * 0.2 + 1.0, "CC {cc}: {most} sends in 200 ms");
        }
        let lat = &rep["latency"]["pipeline"];
        let timing = &rep["read_timing"];
        assert_eq!(timing["reads"], rep["ticks"]);
        assert!(timing["max_work_us"].as_u64().is_some_and(|u| u > 0));
        assert!(timing["max_start_gap_us"].as_u64().is_some_and(|u| u > 0));
        assert_eq!(timing["timer_waits"], 0, "no hardware timer for a fake port");
        assert!(timing["skipped_during_work"].as_u64().unwrap() <= rep["skipped_reads"].as_u64().unwrap());
        assert_eq!(timing["last_skip"].is_null(), rep["skipped_reads"] == 0);
        assert!(lat["samples"].as_u64().unwrap() > 0, "{rep:#}");
        assert!(lat["median_ms"].as_f64().unwrap() < 40.0, "{rep:#}");
        assert!(rep["latency"]["estimate_voice_to_synth_ms"].as_f64().is_some(), "{rep:#}");        assert_eq!(rep["latency"]["synth_response_ms"], 8.2);
        assert_eq!(s.budget().sound_used_s, 2, "the run is charged as 1.5 s of sound, rounded up");
        assert!(s.policies().get(v["job_id"].as_str().unwrap()).is_none(), "the slot is gone with the run");
    }

    /// The status a run publishes says whether its keys wait for the voice, read from the policy
    /// that runs: a Talkbox's do once its key voice is taken out, and Talkbox's own and those of a
    /// policy on the keys alone do not. The Stage view's KEYS readout reads it there. Seen failing
    /// with the field left false in `Latency::stage`: the first read `("talkbox", false)`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_runs_status_says_whether_its_keys_wait_for_the_voice() {
        let r = rig("keys-wait", Some(vowel_fixture()));
        let s = &r.server;
        let keys = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let voice_only = PolicySpec { key_voice: None, ..policy::talkbox() };
        let runs = [
            (json!({"policy": voice_only, "duration_s": 5}), "talkbox", true),
            (json!({"factory": "talkbox", "duration_s": 5}), "talkbox", false),
            (json!({"policy": keys, "duration_s": 5}), "keys", false),
        ];
        for (what, name, waits) in runs {
            let v = body(&s.run_policy(run(what)).await.unwrap());
            let id = v["job_id"].as_str().unwrap().to_string();
            running(s).await;
            let shown = s.engine().policy_status().map(|p| (p.name, p.keys_wait_for_voice));
            assert_eq!(shown, Some((name.to_string(), waits)));
            s.jobs().cancel(&id);
            s.engine().stop_and_panic();
            ended(s, &id).await;
        }
    }

    /// cancel_job ends the run through the panic, as cancelled, and nothing is written after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_job_stops_a_running_policy() {
        let r = rig("cancel", None);
        let (s, began) = (&r.server, Instant::now());
        let policy = json!({"name": "ramp","rules": [{"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [2]}, "max_rate_hz": 100}]});
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        // Three may be the app's own patch, one a panel. The rest are the ramp's.
        let cutoffs = || ccs_after(&r.fake, began).iter().filter(|c| c.2 == panel::DLPF_CUTOFF).count();
        keys::until("the ramp is under way", || cutoffs() > 3 + 5).await;
        // What cancel_job does: mark the job cancelling, then send the panic.
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert!(s.engine().policy_status().is_none(), "a cancelled run leaves no policy on the stage");
        assert!(job["result"]["content"]["stopped"].as_str().unwrap().contains("PANIC"), "{job:#}");
        // The stop gives CENTER its own CUTOFF back, and that may leave after the job reads as ended.
        let own = s.engine().live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF);
        let last = || ccs_after(&r.fake, began).into_iter().rfind(|c| c.2 == panel::DLPF_CUTOFF).map(|c| c.3);
        keys::until("CENTER has its own CUTOFF again", || last() == Some(own)).await;
        let stopped = Instant::now();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(ccs_after(&r.fake, stopped).iter().all(|c| c.2 != panel::DLPF_CUTOFF), "no cutoff CC after the stop");
        assert!(job["result"]["content"]["ccs_sent"].as_u64().unwrap() > 5, "{job:#}");
    }

    /// Runs started at any moment set each tick a short lead before one of the MIDI worker's. Seen failing
    /// with `Pace::step` given no grid: every run missed the worker's ticks by 2 to 4.7 ms.
    ///
    /// It reads when a tick is to be, and not how long a CC then waits to leave (`wait_to_send`). The lead
    /// here is 1.1 ms and the machine wakes a thread 2 to 4 ms late, so which of the two wakes first is luck:
    /// runs that kept step had median waits of 1.7 to 8.1 ms, and runs given no grid 2.4 to 8.4.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_keeps_step_with_the_midi_worker_whenever_it_starts() {
        let r = rig("in-step", None);
        let s = &r.server;
        for i in 0..8 {
            tokio::time::sleep(Duration::from_micros(1300 * i)).await;
            let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 1}))).await.unwrap());
            let job = ended(s, v["job_id"].as_str().unwrap()).await;
            let planned = std::mem::take(&mut *s.planned_ticks.lock().unwrap());
            assert!(planned.len() > 10, "run {i} set itself {} ticks: {job:#}", planned.len());
            let off: Vec<_> = planned.iter().filter(|(lead, off)| !off.is_zero() || *lead < LEAD_MARGIN || *lead > LEAD_MAX).take(3).collect();
            assert!(off.is_empty(), "run {i}, each tick's lead on the worker's and how far it misses it: {off:?}");
        }
    }

    /// From every phase a run can start at, its next tick lands the same lead before a place on
    /// the worker's grid: 3 ms for a slowest tick of 2 ms, and the longest lead for one of 20 ms.
    /// Seen failing with `Pace::step` ignoring the grid: from 0 ms, the tick landed on a place,
    /// with no lead.
    #[test]
    fn a_tick_lands_its_lead_before_the_workers_from_any_phase() {
        let grid = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        for (slowest, lead) in [(ms(2), ms(3)), (ms(20), LEAD_MAX)] {
            for phase in 0..10 {
                let from = grid + ms(phase);
                let mut pace = Pace::new(from, slowest);
                pace.step(Some(grid), from);
                let (place, step) = (pace.next + lead - grid, pace.next - from);
                assert_eq!(place.as_nanos() % tick().as_nanos(), 0, "from {phase} ms: {place:?} after the grid with its lead");
                assert!(step >= ms(5) && step <= ms(15), "from {phase} ms: the next tick came {step:?} later");
            }
        }
    }

    #[test]
    fn multiple_skips_keep_individual_waits_and_bound_the_report() {
        let mut log = ReadTiming::default();
        let start = Instant::now();
        for i in 0..20 {
            let due = start + Duration::from_millis(i * 30);
            let now = due + Duration::from_micros(6000 + i);
            let timer = ps3300_midi::engine::TimerTrace { events: 1, kernel_ms: 16., ..Default::default() };
            log.observe_read([due, now, now, now], 1, Some(timer), None);
        }
        let report = serde_json::to_value(&log).unwrap();
        assert_eq!(report["first_skips"][0]["read"], 1);
        assert!(report["first_skips"][0].get("previous_work").is_none());
        assert_eq!(report["first_skips"][1]["wake_delay_us"], 6001);
        assert_eq!(report["first_skips"][1]["previous_wait"]["events"], 1);
        assert_eq!(report["first_skips"].as_array().unwrap().len(), 16);
        assert_eq!(report["skip_events"], 20);
        assert_eq!(report["last_skip"]["read"], 20);
        assert_eq!(report["last_skip"]["previous_work"]["start_delay_us"], 6018);
    }

    #[test]
    fn previous_work_distinguishes_the_same_late_start_with_and_without_a_wait() {
        // One start 6069 us after its due time. Either the previous read
        // ran long enough to prevent a wait, or a timer returned late.
        let start = Instant::now();
        let at = |us| start + Duration::from_micros(us);
        let timer = ps3300_midi::engine::TimerTrace { events: 1, ..Default::default() };
        for (wrote, after, wait, wake, overhang) in [
            (15_900, 16_067, None, 2, 6067),
            (3900, 4067, Some(timer), 6069, 0),
        ] {
            let mut log = ReadTiming::default();
            log.observe_read([start, at(2000), at(wrote), at(after)], 0, None, None);
            log.observe_read([at(10_000), at(16_069), at(17_208), at(17_208)], 1, wait, None);
            let report = serde_json::to_value(&log).unwrap();
            let skip = &report["last_skip"];
            assert_eq!(skip, &report["first_skips"][0]);
            assert_eq!(skip["wake_delay_us"], wake);
            assert_eq!(skip["previous_wait"].is_null(), wait.is_none());
            assert_eq!(skip["work_us"], 1139);
            assert_eq!(skip["previous_work"], json!({
                "due_gap_us": 10_000, "start_delay_us": 2000, "work_us": wrote - 2000,
                "after_write_us": 167, "write_overhang_us": wrote.saturating_sub(10_000), "overhang_us": overhang
            }));
        }
    }

    #[test]
    fn the_last_skipped_read_keeps_its_own_wake_and_work_times() {
        let mut log = ReadTiming::default();
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let timer = ps3300_midi::engine::TimerTrace { events: 1, kernel_ms: 11., ..Default::default() };
        log.observe_read([start, start, ms(1), ms(2)], 0, None, None);
        log.observe_read([ms(10), ms(16), ms(17), ms(19)], 1, Some(timer), None);
        log.observe_read([ms(30), ms(30), ms(35), ms(36)], 0, None, None);
        assert_eq!((log.max_start_gap_us, log.max_work_us, log.max_after_write_us), (16_000, 5_000, 2_000));
        let event = log.last_skip.unwrap();
        assert_eq!((event.read, event.places, event.wake_delay_us, event.work_us), (2, 1, 6_000, 1_000));
        assert_eq!(event.after_write_us, 2_000);
        assert_eq!(event.previous_wait.unwrap().events, 1);
    }

    #[test]
    fn a_sudden_lead_increase_counts_the_worker_place_lost_in_alignment() {
        let grid = Instant::now() + Duration::from_secs(1);
        let us = Duration::from_micros;
        for (work, delay, lost, next) in [(5050, 0, 0, 5050), (5300, 0, 1, 14800), (5300, 11000, 2, 24800)] {
            let mut pace = Pace::new(grid - us(1100), us(100));
            assert_eq!(pace.step(Some(grid), pace.next).skipped(), 0);
            let due = pace.next;
            let began = due + us(delay);
            let wrote = began + us(work);
            let lead = pace.lead();
            pace.worked(began, wrote);
            let step = pace.step(Some(grid + tick() * 2), began);
            assert_eq!(pace.next, due + us(next), "do not move the actual read deadline");
            assert_eq!(step.skipped(), lost, "work {work} us, delay {delay} us");
            let phase = pace.skip_phase([due, began, wrote], lead, Some(grid), due, (step, 0));
            assert_eq!(phase.map(|s| s.during_alignment), (lost > 0).then_some(1));
            assert_eq!(phase.map(|s| s.first_target_from_due_us), (lost > 0).then_some(Some(11100)));
        }
    }

    #[test]
    fn quick_read_522_depends_on_worker_phase_and_forcing_a_read_can_erase_a_cc() {
        use ps3300_midi::scheduler::OutputScheduler;
        let us = Duration::from_micros;
        let due = Instant::now();
        let began = due + us(1485);
        let wrote = began + us(4922);
        let after = wrote + us(2);
        for (prior, lost, gap) in [(1000, 1, 14593), (1500, 0, 5093)] {
            let grid = due + us(prior + 1000);
            let mut pace = Pace::new(due, us(prior));
            let lead = pace.lead();
            pace.worked(began, wrote);
            let step = pace.step(Some(grid), began);
            let skipped = step.skipped();
            assert_eq!(skipped, lost);
            assert_eq!(pace.advance_past_work(after), 0);
            assert_eq!(pace.next - began, us(gap));

            // Model a subsequent 250 µs update of the same CENTER resonator.
            // Drain the real scheduler on a fake grid. No sleeps or MIDI.
            let sends = |next: Instant| {
                let mut worker = OutputScheduler::new(8);
                let mut sent = Vec::new();
                let mut pending = [(wrote, 21), (next + us(250), 49)].into_iter().peekable();
                for at in [grid, grid + tick(), grid + tick() * 2] {
                    while let Some((_, value)) = pending.next_if(|(t, _)| *t <= at) {
                        worker.stage(1, 51, value);
                    }
                    for packet in worker.drain(at) {
                        sent.push(((at - due).as_micros(), packet));
                    }
                }
                sent
            };
            let phase = pace.skip_phase([due, began, wrote], lead, Some(grid), due, (step, 0));
            if lost == 0 {
                assert!(phase.is_none());
                assert_eq!(sends(pace.next), [(12500, [0xb1, 51, 49])]);
                continue;
            }
            assert_eq!(sends(pace.next), [(12000, [0xb1, 51, 21]), (22000, [0xb1, 51, 49])]);
            assert_eq!(sends(began + us(5000)), [(12000, [0xb1, 51, 49])]);
            let mut log = ReadTiming::default();
            log.observe_read([due, began, wrote, after], skipped, None, phase);
            let report = serde_json::to_value(&log).unwrap();
            let phase = &report["last_skip"]["phase"];
            assert_eq!(phase["prior_lead_us"], 2000);
            assert_eq!(phase["proposed_lead_us"], 5922);
            assert_eq!(phase["first_target_from_due_us"], 12000);
            assert_eq!(phase["next_from_start_us"], 14593);
            assert_eq!(phase["write_on_send_log_us"], 6407);
        }
    }

    #[test]
    fn quiet_alignment_overrun_cannot_borrow_lead_from_the_following_update() {
        use ps3300_midi::scheduler::OutputScheduler;
        let us = Duration::from_micros;
        // An empty read can still be followed by two changes of one CC.
        // Keep the spacing guard even in the attempted recovery. Only
        // the available worker lead differs between these schedules.
        for (prior, wake, work, tail, next_work) in [(1514, 270, 7439, 1, 3000), (1576, 57, 5842, 2, 5000)] {
            let due = Instant::now();
            let first = due + tick() + us(prior);
            let began = due + us(wake);
            let wrote = began + us(work);
            let after = wrote + us(tail);
            let mut pace = Pace::new(due, us(prior) - LEAD_MARGIN);
            pace.aligned_lead = Some(us(prior));
            pace.worked(began, wrote);
            let step = pace.step(Some(first), began);
            assert_eq!((step.alignment, step.spacing, pace.advance_past_work(after)), (1, 0, 0));
            assert!(first - pace.lead() < began + tick() / 2);
            assert!(first - pace.lead() < after);
            assert_eq!(pace.next + pace.lead(), first + tick());

            let updates = |at: Instant, target: Instant| {
                let mut p = Pace::new(at, pace.slowest);
                p.aligned_lead = Some(target - at);
                let write = at + us(next_work);
                p.worked(at, write);
                assert_eq!(p.step(Some(target), at).skipped(), 0);
                assert!(p.next >= at + tick() / 2 && p.next > write);
                let mut worker = OutputScheduler::new(8);
                let mut pending = [(write, 21), (p.next + us(250), 49)].into_iter().peekable();
                let mut sent = Vec::new();
                for grid in [first, first + tick(), first + tick() * 2] {
                    while let Some((_, value)) = pending.next_if(|(when, _)| *when <= grid) {
                        worker.stage(1, 51, value);
                    }
                    sent.extend(worker.drain(grid));
                }
                sent
            };
            let forced = (after + LEAD_MARGIN).max(began + tick() / 2);
            assert_eq!(updates(pace.next, first + tick()), [[0xb1, 51, 21], [0xb1, 51, 49]]);
            assert_eq!(updates(forced, first), [[0xb1, 51, 49]]);
        }
    }

    #[test]
    fn spacing_uses_the_change_in_worker_lead_as_well_as_wake_delay() {
        let us = Duration::from_micros;
        let due = Instant::now();
        // Prior lead, wake delay, work through write, expected spacing skips.
        // At 4,184 us the lead increase leaves exactly 5 ms, still usable.
        for (prior, wake, work, lost) in [
            (1748, 3437, 1564, 0), (1748, 4184, 1564, 0), (1748, 4185, 1564, 1),
            (3511, 5600, 735, 1), (1145, 2780, 3060, 1), (1630, 1204, 541, 0),
        ] {
            let target = due + us(prior);
            let began = due + us(wake);
            let wrote = began + us(work);
            let mut pace = Pace::new(due, us(prior) - LEAD_MARGIN);
            pace.aligned_lead = Some(us(prior));
            pace.worked(began, wrote);
            let step = pace.step(Some(target), began);
            assert_eq!((step.alignment, step.spacing), (0, lost), "wake {wake}");
            assert_eq!(pace.next + pace.lead(), target + tick() * (1 + lost));
            assert!(pace.next >= began + tick() / 2);
            // A write can miss its own deadline without skipping a read.
            if prior == 1630 {
                assert_eq!(wrote - target, us(115));
            }
        }
    }

    #[test]
    fn idle_replay_preserves_a_read_lost_only_to_lead_growth() {
        let us = Duration::from_micros;
        let due = Instant::now();
        let target = due + us(1717);
        let began = due + us(4976);
        let mut p = Pace::new(due, us(717));
        let prior = Some(us(1717));
        p.aligned_lead = prior;
        p.worked(began, began + us(1149));
        let mut step = p.step(Some(target), began);
        // These are the unchanged results for a read with a write.
        assert_eq!(step.skipped(), 1);
        assert_eq!(p.next, due + us(19568));
        assert!(p.retain_idle_read(&mut step, prior, [due, began, began + us(1152)]));
        assert_eq!(step.skipped(), 0);
        assert_eq!(p.lead(), us(2149), "keep the full work estimate");
        assert_eq!(p.next - began, us(5000));
        assert_eq!(p.next + p.aligned_lead.unwrap(), target + tick());
        let next = p.next;
        p.worked(next, next + us(300));
        assert_eq!(p.step(Some(target + tick()), next).skipped(), 0);
        assert_eq!(p.next + p.lead(), target + 2 * tick());
    }

    #[test]
    fn idle_replay_can_defer_a_read_with_falling_or_light_work_after_a_late_wake() {
        let due = Instant::now();
        let us = Duration::from_micros;
        // The first case lost a turn with only a few microseconds of spacing
        // to make up. Check both independent limits on the adjusted lead.
        for (old, wake, cost, keep) in [
            (1261, 5005, 67, true),
            (1261, 5261, 67, true),  // exactly 1 ms until the worker tick
            (1261, 5262, 67, false),
            (2000, 5501, 700, true), // 990 µs forecast plus 500 µs reserve, with 9 µs to spare
            (2000, 5510, 700, true),
            (2000, 5511, 700, false),
            // Observed 5,003 µs wake. The new forecast is up 46 µs,
            // yet the worker tick still has 1,140 µs available.
            (1143, 5003, 189, true),
            (1143, 5143, 500, true), // 1 ms left, twice the forecast
            (1143, 5144, 500, false),
            (1500, 5001, 500, true),
            (1500, 5001, 501, false),
            (2000, 5010, 1000, false), // no decrease in a heavy forecast
            (1261, 7031, 67, false),
        ] {
            let prior = us(old);
            let grid = due + prior;
            let began = due + us(wake);
            let wrote = began + us(cost);
            let mut pace = Pace::new(due, prior - LEAD_MARGIN);
            pace.aligned_lead = Some(prior);
            pace.worked(began, wrote);
            let forecast = pace.lead();
            let mut step = pace.step(Some(grid), began);
            assert_eq!(step.skipped(), 1);
            let skipped = pace.next;
            assert_eq!(pace.retain_idle_read(&mut step, Some(prior), [due, began, wrote + us(2)]), keep, "{old}, {wake}");
            assert_eq!(pace.lead(), forecast);
            if keep {
                let actual = pace.aligned_lead.unwrap();
                assert_eq!(step.skipped(), 0);
                assert_eq!(pace.next, began + tick() / 2);
                assert_eq!(pace.next + actual, grid + tick());
                assert!(actual >= LEAD_MARGIN && actual >= pace.slowest + LEAD_MARGIN / 2);
                let next = pace.next;
                if wake == 5005 {
                    // A slower read after the deferral must report its lost
                    // worker tick against the lead actually used.
                    let wrote = next + us(5300);
                    pace.worked(next, wrote);
                    let grid = Some(grid + tick());
                    let step = pace.step(grid, next);
                    let phase = pace.skip_phase([next, next, wrote], actual, grid, due, (step, 0)).unwrap();
                    assert_eq!(phase.during_alignment, 1);
                    assert_eq!(phase.prior_lead_us, 1256);
                    assert_eq!(phase.proposed_lead_us, 6300);
                    assert_eq!(phase.first_target_from_due_us, Some(11256));
                } else {
                    assert_eq!(pace.step(Some(grid + tick()), next).skipped(), 0);
                    assert_eq!(pace.next + forecast, grid + tick() * 2);
                }
            } else {
                assert_eq!(step.skipped(), 1);
                assert_eq!(pace.next, skipped);
                assert_eq!(pace.aligned_lead, Some(forecast));
            }
        }
    }

    #[test]
    fn idle_replay_keeps_spacing_and_preserves_overrun_reports() {
        let due = Instant::now();
        let us = Duration::from_micros;
        for (prior, wake, work, tail, shift, keep) in [
            (1500, 5000, 1000, 0, 0, true), // exactly half the margin
            (1500, 5000, 1001, 0, 0, false),
            (1500, 5001, 501, 0, 0, false), // wake alone broke spacing
            (1500, 5000, 1000, 0, 1, false), // grid changed
            (3000, 1500, 5800, 0, 0, false), // work already ran past the read
            (1500, 5000, 1000, 3001, 0, false), // publication ran long
            (1500, 5000, 1000, 19000, 0, false),
            (1448, 9044, 706, 3, 0, false), // timer returned too late
        ] {
            let mut p = Pace::new(due, us(prior) - LEAD_MARGIN);
            p.aligned_lead = Some(us(prior));
            let began = due + us(wake);
            let wrote = began + us(work);
            let after = wrote + us(tail);
            let grid = Some(due + us(prior + shift));
            p.worked(began, wrote);
            let mut step = p.step(grid, began);
            assert_eq!(step.skipped(), 1);
            let scheduled = p.next;
            for previous in [None, Some(us(prior))] {
                let kept = p.retain_idle_read(&mut step, previous, [due, began, after]);
                assert_eq!(kept, keep && previous.is_some(), "wake {wake}, work {work}, tail {tail}");
                if !kept {
                    assert_eq!(p.next, scheduled);
                }
            }
            assert!(p.next >= began + tick() / 2);
            let passed = p.advance_past_work(after);
            let phase = p.skip_phase([due, began, wrote], us(prior), grid, due, (step, passed));
            if keep {
                assert!(phase.is_none());
                assert_eq!(p.aligned_lead, Some(us(1500)));
            } else {
                assert_eq!(phase.unwrap().proposed_lead_us, p.lead().as_micros());
            }
        }
    }

    #[test]
    fn a_short_late_wake_keeps_the_next_voice_read() {
        let grid = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        // A one ms analysis normally starts two ms ahead of the worker.
        // A three ms late wake leaves seven ms until the next read.
        let due = grid - ms(2);
        let began = due + ms(3);
        let mut pace = Pace::new(due, ms(1));
        pace.worked(began, began + ms(1));
        assert_eq!(pace.step(Some(grid), began).skipped(), 0, "a delayed start is not three extra ms of analysis");
        assert_eq!(pace.next, due + tick());
    }

    #[test]
    fn a_stalled_voice_read_keeps_the_last_due_place_and_the_next_usable_tick() {
        let due = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        let mut pace = Pace::new(due, ms(1));
        // A short write targets 2 ms. Publishing its result stalls until 45 ms.
        pace.worked(due, due + ms(1));
        assert_eq!(pace.step(Some(due + ms(52)), due).skipped(), 0);
        let after = due + ms(45);
        let passed = pace.advance_past_work(after);
        let resume = after.max(pace.next);
        assert_eq!(resume, after, "read the latest input immediately");
        pace.worked(resume, resume + ms(1));
        assert_eq!(pace.step(Some(due + ms(52)), resume).skipped(), 0);
        assert_eq!(pace.next, due + ms(50), "the read still fits before the worker at 52 ms");
        assert_eq!(passed, 3, "the 10, 20 and 30 ms places went by");
    }

    #[test]
    fn work_overruns_count_only_expired_places_after_the_spacing_guard() {
        let due = Instant::now() + Duration::from_secs(1);
        let at = |ms| due + Duration::from_millis(ms);
        for (end, passed, next) in [(19, 0, 20), (20, 0, 20), (29, 0, 20), (30, 1, 30), (47, 2, 40)] {
            let mut pace = Pace::new(due, Duration::ZERO);
            assert_eq!(pace.step(None, at(6)).skipped(), 1, "spacing already excluded the 10 ms place");
            assert_eq!(pace.advance_past_work(at(end)), passed, "finished at {end} ms");
            assert_eq!(pace.next, at(next), "finished at {end} ms");
        }
    }

    #[test]
    fn time_spent_publishing_a_read_is_not_charged_as_the_next_wake() {
        let due = Instant::now() + Duration::from_secs(1);
        let at = |ms| due + Duration::from_millis(ms);
        let mut log = ReadTiming::default();
        log.observe_read([due, due, at(1), at(45)], 3, None, None);
        log.observe_read([at(40), at(46), at(47), at(47)], 1, None, None);
        assert_eq!(log.max_after_write_us, 44_000);
        assert_eq!(log.max_wake_delay_us, 1_000);
        assert_eq!(log.last_skip.unwrap().wake_delay_us, 1_000);
        let prev = log.last_skip.unwrap().previous_work.unwrap();
        assert_eq!((prev.due_gap_us, prev.write_overhang_us, prev.overhang_us), (40_000, 0, 5_000));
    }

    #[test]
    fn a_late_voice_read_does_not_trigger_a_second_immediate_read() {
        let grid = Instant::now() + Duration::from_secs(1);
        for (late, missed) in [(0, 0), (5, 0), (6, 1), (13, 1), (23, 2), (1023, 102)] {
            let due = grid - LEAD_MAX;
            let began = due + Duration::from_millis(late);
            let mut pace = Pace::new(due, LEAD_MAX);
            let skipped = pace.step(Some(grid), began).skipped();
            assert!(pace.next >= began + tick() / 2, "second read too soon after a {late} ms delay");
            assert_eq!(skipped, missed);
            assert_eq!(pace.next + LEAD_MAX, grid + tick() * (missed + 1));
        }
    }

    /// The nearest place on the grid, either side of the place given.
    #[test]
    fn the_nearest_grid_place_is_found_either_side() {
        let grid = Instant::now() + Duration::from_secs(1);
        let ms = Duration::from_millis;
        assert_eq!(nearest_on_grid(grid + ms(24), grid), grid + ms(20));
        assert_eq!(nearest_on_grid(grid + ms(26), grid), grid + ms(30));
        assert_eq!(nearest_on_grid(grid - ms(24), grid), grid - ms(20));
        assert_eq!(nearest_on_grid(grid, grid), grid);
    }

    /// An agent's run is watched by the level guard: a synth input held over the ceiling stops it
    /// with a PANIC well before its length, and the job's result gives the guard's message. Seen
    /// failing with the guard not armed in `start_policy_with` (the result's level_guard was null,
    /// not watching).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_level_guard_stops_a_loud_policy_run() {
        let r = rig("guard", None);
        let s = &r.server;
        loud_synth_input(&r);
        let started = Instant::now();
        let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 10}))).await.unwrap());
        assert_eq!(v["level_guard"]["watching"], true, "{v:#}");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(started.elapsed() < Duration::from_secs(5), "stopped long before its 10 s: {job:#}");
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default().to_string();
        assert!(stopped.contains("Level guard stopped run_policy ramp"), "{job:#}");
        assert!(s.engine().panic_count() > 0, "PANIC sent");
        assert!(s.engine().policy_status().is_none(), "the run left the stage");
    }

    /// The worker has a job but is waiting for its setup ticket. Stop in
    /// that interval, when there is no ticket yet for PANIC to retire.
    #[tokio::test(flavor = "multi_thread")]
    async fn window_setup_obeys_a_stop_after_launch_before_the_ticket() {
        for panic in [true, false] {
            let r = rig(&format!("before-ticket-{panic}"), None);
            let window = r.server.new_session();
            let engine = window.engine();
            let mut spec: PolicySpec = serde_json::from_value(ramp_policy()).unwrap();
            spec.setup = Some(serde_json::from_value(json!({"all_panels":{"cutoff":0.91}})).unwrap());
            let policy = Policy::new(spec).unwrap();
            let mut reads = window.policy_can_start(&policy).unwrap();
            reads.origin = Some((engine.route_generation(), engine.panic_count()));
            reads.after_launch = Some(if panic {
                |s, _| s.engine().stop_and_panic()
            } else {
                |s, id| { assert!(s.jobs().cancel(id).is_some()); }
            });
            let before = engine.live_patch();
            let history = engine.read(|s| s.history.len());
            let launch = window.start_policy(None, policy, None::<Duration>, reads);
            eventually("the rejected setup retired", || r.server.window_run_refusal().is_none()).await;
            assert_eq!(engine.read(|s| s.history.len()), history, "a stopped setup wrote an edit, panic={panic}");
            assert!(launch.is_err(), "a stopped setup claimed to be running");
            assert_eq!(engine.live_patch().diff(&before).count(), 0);
            assert!(window.policies().kept().is_none());
        }
    }

    #[tokio::test]
    async fn revoked_setup_cannot_detune_after_the_cc_edit() {
        let r = rig("revoked-pots", None);
        let s = &r.server;
        let e = s.engine();
        r.fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(13, "Held"));
        e.request_current_dump();
        eventually("the edit buffer is read", || e.has_edit_buffer() && e.pots_on_synth(0).is_some()).await;
        let before = e.live_patch();
        let history = e.read(|s| s.history.len());
        let ticket = e.arm_restore();
        let op = ps3300_midi::operation::Operation::new(e.panic_count());
        op.revoke();
        let result = ps3300_midi::operation::Operation::enter(Some(op), || {
            s.detune_restorable(ticket, [15., 0., -15.], "test", false)
        });
        assert_eq!(e.read(|s| s.history.len()), history, "detune edited after cancellation");
        assert_eq!(result["pots_by"], "not set: the run was stopped first");
        assert_eq!(e.live_patch().diff(&before).count(), 0);
        e.finish_restore(ticket);
    }

    /// Another connection can come between the loop's own look and its write, which is then refused. The
    /// report says it as it does when the look sees it. Seen failing with the refusal's words passed on:
    /// "The connection changed. Start a new run."
    #[tokio::test]
    async fn a_new_connection_reads_the_same_whichever_check_sees_it() {
        let r = rig("route-words", None);
        let e = r.server.engine();
        let op = ps3300_midi::operation::Operation::new(e.panic_count());
        op.bind_route(e.route_generation());
        let why = || ps3300_midi::operation::Operation::enter(Some(op.clone()), || lost_why(&r.server, e.panic_count(), "job-1", 0));
        assert_eq!(why(), None);
        let was = e.route_generation();
        e.set_global_channel(5).unwrap();
        eventually("the connection is another one", || e.route_generation() != was).await;
        assert_eq!(why().as_deref(), Some(CONNECTION_CHANGED));
    }

    /// With only the connected check, a stale route acquired job-1.
    #[tokio::test(flavor = "multi_thread")]
    async fn false_witness_checks_the_original_choice_again_at_admission() {
        let r = rig("witness-admission", None);
        let window = r.server.new_session();
        let engine = window.engine();
        let route = engine.route_generation();
        let panics = engine.panic_count();
        for (port, stops) in [(route.wrapping_sub(1), panics), (route, panics.wrapping_sub(1))] {
            let err = window.start_window_witness(port, stops).unwrap_err();
            assert!(err.contains("choose False Witness again"), "{err}");
            assert!(engine.policy_status().is_none());
            assert!(r.server.window_run_refusal().is_none());
        }
    }

    /// The window's run has no length: hours in, it still goes, its status and its job say so, and
    /// it ends when it is told to. The run is taken to have begun three hours ago, by its own
    /// clock. An agent's run given no length is refused. Seen
    /// failing with the run given 600 s for its missing length in `start_policy_with`: "it reached
    /// its length" at the first look.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_window_run_goes_on_until_it_is_stopped() {
        let r = rig("window-hours", None);
        let mut window = r.server.new_session();
        window.already_ran = Duration::from_secs(3 * 3600);
        let spec: PolicySpec = serde_json::from_value(ramp_policy()).unwrap();
        let id = window.start_window_policy(Policy::new(spec.clone()).unwrap(), None::<Duration>).unwrap();
        // Some of its ticks, all of them past three hours.
        let mut job = json!({});
        for _ in 0..500 {
            job = window.job_json(&id).unwrap();
            if job["live"]["ticks"].as_u64().is_some_and(|n| n > 50) || job["state"] != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(window.window_policy_ended(&id), None, "{job:#}");
        assert!(job["live"]["elapsed_s"].as_f64().is_some_and(|s| s > 10_800.0), "{job:#}");
        assert_eq!((&job["expected_s"], &job["progress"]), (&Value::Null, &Value::Null), "{job:#}");
        assert_eq!(window.engine().policy_status().map(|p| p.duration_ms), Some(None));
        assert!(window.engine().try_arm_policy_restore().unwrap_err().contains("policy ramp is running"));
        assert!(window.stop_window_policy(&id, "the switch was turned off"));
        ended(&window, &id).await;
        assert!(window.window_policy_ended(&id).is_some_and(|w| w.contains("the switch was turned off")));
        let admitted = r.server.admit(Use::Play(Duration::from_secs(1))).unwrap();
        let refused = r.server.start_policy(Some(&admitted), Policy::new(spec).unwrap(), None::<Duration>, StartReads::default());
        assert!(refused.is_err_and(|e| e.contains("needs a length")));
    }

    /// Count comparisons instead of putting a wall-clock deadline on a loaded test machine.
    #[test]
    fn live_latency_takes_fewer_comparisons_than_one_full_sort() {
        let mut latency = Latency::for_run(None);
        for i in 0..MAX_LATENCY_SAMPLES {
            let ms = ((i * 8191) % MAX_LATENCY_SAMPLES) as f64 / 1000.0;
            latency.push(Some(ms), ms);
        }
        let mut sorted = latency.samples.clone();
        let mut sort_count = 0;
        sorted.sort_by(|a, b| {
            sort_count += 1;
            a.total_cmp(b)
        });
        let mut live_count = 0;
        let pair = latency.live_quantiles(|a, b| {
            live_count += 1;
            a.total_cmp(b)
        });
        assert_eq!(pair, (quantile(&sorted, 0.5), quantile(&sorted, 0.95)));
        assert!(live_count < sort_count, "{live_count} comparisons live, {sort_count} for a full sort");
    }

    #[test]
    fn live_latency_matches_the_report_without_reordering_the_ring() {
        let runner = Runner::new(Policy::new(policy::talkbox()).unwrap());
        let mut latency = Latency::for_run(Some((10.0, 25.0, 17.5, 10.0)));
        latency.follow(runner.policy());
        let storage = (latency.samples.as_ptr(), latency.waits.as_ptr(), latency.scratch.as_ptr());
        let mut pushed = 0;
        for count in [0, 1, 2, 3, 10, 11, 19, 20, 21, 101, MAX_LATENCY_SAMPLES, MAX_LATENCY_SAMPLES + 379] {
            while pushed < count {
                // Repeated measurements, a long tail, and CCs without an input sample.
                let ms = if pushed.is_multiple_of(31) { 87.58 } else { (pushed * 17 % 137) as f64 / 9.0 };
                latency.push(Some(ms), ms / 2.0);
                latency.push(None, 0.7);
                pushed += 1;
            }
            let ring = latency.samples.clone();
            let final_report = latency.json();
            let stage = latency.stage(&runner, 0, None, false, None, None);
            assert_eq!(stage.latency_samples, count.min(MAX_LATENCY_SAMPLES));
            assert_eq!(json!(stage.pipeline_median_ms), final_report["pipeline"]["median_ms"], "after {count} samples");
            assert_eq!(json!(stage.pipeline_p95_ms), final_report["pipeline"]["p95_ms"], "after {count} samples");
            assert_eq!(json!(stage.estimate_voice_to_synth_ms), final_report["estimate_voice_to_synth_ms"]);
            assert_eq!(latency.samples, ring);
            assert_eq!(storage, (latency.samples.as_ptr(), latency.waits.as_ptr(), latency.scratch.as_ptr()));
        }
    }

    /// The latency figures are over the newest CCs, so hours in they still say how the run does
    /// now, and their memory does not grow. Seen failing with the push stopping at the cap: the
    /// median stayed at the first hours' 10 ms.
    #[test]
    fn the_latency_kept_is_the_newest() {
        let mut l = Latency::default();
        for ms in [10.0, 30.0] {
            for _ in 0..MAX_LATENCY_SAMPLES {
                l.push(Some(ms), ms);
            }
        }
        assert_eq!((l.samples.len(), l.waits.len()), (MAX_LATENCY_SAMPLES, MAX_LATENCY_SAMPLES));
        assert_eq!((l.live_quantiles(f64::total_cmp).0, quantile(&l.waits, 0.5)), (Some(30.0), Some(30.0)));
    }

    /// The window's Stage run is a play path too, and plays for as long as it is let: a synth input
    /// held over the ceiling stops it with a PANIC, and the switch reads the guard's message as why
    /// it ended. Seen failing with the guard armed only for an admitted run in `start_policy_with`
    /// (the run went on to its length).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_level_guard_stops_a_loud_window_run() {
        let r = rig("guard-window", None);
        let s = &r.server;
        loud_synth_input(&r);
        let window = s.new_session();
        let started = Instant::now();
        let spec = serde_json::from_value(ramp_policy()).unwrap();
        let id = window.start_window_policy(Policy::new(spec).unwrap(), Duration::from_secs(10)).unwrap();
        let job = ended(s, &id).await;
        r.stop.store(true, Ordering::SeqCst);
        assert!(started.elapsed() < Duration::from_secs(5), "stopped long before its 10 s: {job:#}");
        let why = window.window_policy_ended(&id).expect("ended");
        assert!(why.contains("Level guard stopped run_policy ramp"), "{why}");
        assert!(s.engine().panic_count() > 0, "PANIC sent");
        assert!(s.engine().policy_status().is_none(), "the run left the stage");
        assert!(s.hub().last_trip().is_some_and(|t| t.job == "run_policy ramp" && t.blind.is_none()), "{:?}", s.hub().last_trip());
    }

    /// A guard's PANIC that lands after the check at the top of a tick and before that tick's
    /// write is still reported with the guard's message. The call before the write keeps a guard
    /// stop in the hub as the guard does, then sends PANIC, so the write is the first to see it.
    /// Seen failing with the refused write reading `lost_control` alone: the run said "stopped by
    /// PANIC or by the person at the workstation taking control".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_guard_panic_between_the_check_and_the_write_is_named() {
        use ps3300_audio::guard::{StopOutcome, Trip};
        let r = rig("guard-gap", None);
        let s = &r.server;
        let (hub, engine) = (s.hub().clone(), s.engine().clone());
        let fired = Arc::new(AtomicBool::new(false));
        let once = fired.clone();
        BEFORE_WRITE.lock().unwrap().push(("gap".to_string(), Arc::new(move || {
            if once.swap(true, Ordering::SeqCst) {
                return;
            }
            hub.record_trip(Trip {
                job: "run_policy gap".into(),
                device: "test input".into(),
                input_channel: 1,
                level_dbfs: -0.9,
                ceiling_dbfs: -3.0,
                over_ms: 300,
                at_unix_ms: unix_ms(),
                blind: None,
                panic: StopOutcome::Sent,
            });
            engine.stop_and_panic();
        })));
        let mut policy = ramp_policy();
        policy["name"] = json!("gap");
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        BEFORE_WRITE.lock().unwrap().retain(|(name, _)| name != "gap");
        assert!(fired.load(Ordering::SeqCst), "the call before the write ran: {job:#}");
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default();
        assert!(stopped.contains("Level guard stopped run_policy gap"), "{job:#}");
        assert!(!stopped.contains(crate::measure::STOPPED_BY), "{job:#}");
    }

    /// A policy that moves RIGHT's cutoff with the time, needing no mic.
    fn ramp_policy() -> Value {
        json!({"name": "ramp", "rules": [{"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [2]}, "max_rate_hz": 100}]})
    }

    /// Put a synth input in the rig's hub fed at 0.9 of full scale (-0.9 dBFS, over the -3 dBFS
    /// exploration ceiling) in real time until the rig's stop flag is set.
    fn loud_synth_input(r: &Rig) {
        const SR: u32 = 8000;
        let (input, mut w) = HubInput::synthetic("Loud synth", 0, SR);
        w.push(&[0.9; 160]);
        r.server.hub().insert(Role::Synth, input);
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 160u64;
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * f64::from(SR)) as u64 + 160 {
                    w.push(&[0.9; 160]);
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
    }

    /// Waits until a run's loop has started (it puts the run on the window's stage first).
    async fn running(s: &Ps3300McpServer) {
        for _ in 0..600 {
            if s.engine().policy_status().is_some() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the policy never started");
    }

    /// The window taking control stops the run, and the run names what the window touched; so
    /// does turning the speaker saver off.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_or_the_saver_switched_off_stops_a_policy() {
        let r = rig("takeover", None);
        let s = &r.server;
        let policy = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let v = body(&s.run_policy(run(json!({"policy": policy.clone(), "duration_s": 10}))).await.unwrap());
        running(s).await;
        s.engine().window_took_control("CUTOFF knob");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert!(job["result"]["content"]["stopped"].as_str().unwrap().contains("took control (CUTOFF knob)"), "{job:#}");

        // The window ended this session's lease; take it back as acquire_control does.
        s.engine().claim_control(&s.claimant(), true, Duration::ZERO).unwrap();
        let v = body(&s.run_policy(run(json!({"policy": policy.clone(), "duration_s": 10}))).await.unwrap());
        running(s).await;
        s.engine().write(|st| st.limiter.speaker_saver = false);
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(job["result"]["content"]["stopped"].as_str().unwrap().contains("speaker saver"), "{job:#}");
        let takes = s.budget().takes_used;
        let again = s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap();
        assert!(again.is_error == Some(true) && text(&again).contains("speaker saver is off"), "{}", text(&again));
        assert_eq!(s.budget().takes_used, takes, "a refusal charges nothing");
    }

    /// Keys played on the synth's own keyboard move the field their rule maps them to.
    #[tokio::test(flavor = "multi_thread")]
    async fn keys_on_the_synth_keyboard_drive_a_policy() {
        let r = rig("keys", None);
        let s = &r.server;
        let policy = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [3]}}]});
        let cutoff = || s.engine().live_patch().get(CcTarget::Panel(2), panel::DLPF_CUTOFF);
        let was = cutoff();
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 1.5}))).await.unwrap());
        tokio::time::sleep(Duration::from_millis(150)).await;
        for k in [60, 64, 67] {
            r.fake.play_key(k, true);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(cutoff(), unit_to_cc(0.5), "three keys: 0.2 + 0.4 x 3/4");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(cutoff(), was, "put back when the run ends");
        assert_eq!(job["result"]["content"]["last_inputs"]["keys"], json!([60, 64, 67]));
        // The report carries the gesture the runner read from those keys: 64 to 67 was the last step.
        assert_eq!(job["result"]["content"]["last_inputs"]["key_gesture"]["interval_semitones"], json!(3.0), "{job:#}");
    }

    /// An outside MIDI clock reaches a running policy while the set list follows it, and not once it
    /// is told not to. Seen failing with the run given no clock.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_followed_clock_reaches_a_running_policy() {
        let r = rig("clock", None);
        let s = &r.server;
        let desk = Arc::new(crate::scene_tools::SceneDesk::load(None));
        crate::scene_tools::attach(s.engine(), desk.clone());
        let (inbox, going) = (desk.inbox().clone(), Arc::new(std::sync::atomic::AtomicBool::new(true)));
        let go = going.clone();
        let drums = std::thread::spawn(move || {
            let start = Instant::now();
            for k in 0u32.. {
                // Stamped with the time it was due. On a busy machine this thread wakes late, and
                // stamps taken then move the tempo: 158.9 read with every fifth tick 12 ms late.
                let due = start + Duration::from_secs_f64(f64::from(k) * 60.0 / (150.0 * 24.0));
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if !go.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                inbox.hear("Drums", &[0xF8], due);
            }
        });
        let policy = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [3]}}]});
        let seen = async || {
            let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 1.0}))).await.unwrap());
            let job = ended(s, v["job_id"].as_str().unwrap()).await;
            assert_eq!(job["state"], "done", "{job:#}");
            job["result"]["content"]["last_inputs"]["clock"]["bpm"].as_f64()
        };
        let followed = seen().await;
        desk.change(|l| {
            l.follow_clock = false;
            Ok(())
        })
        .unwrap();
        let ignored = seen().await;
        going.store(false, std::sync::atomic::Ordering::SeqCst);
        drums.join().unwrap();
        assert!(followed.is_some_and(|b| (b - 150.0).abs() < 8.0), "{followed:?}");
        assert_eq!(ignored, None);
    }

    /// update_policy swaps the rules of a running policy; the swap takes effect within a tick or two. It
    /// lays the new policy's setup with no undo step and names none: a client that undid the step by its
    /// name would take back the player's own last change. Seen failing with the name in the answer, as it
    /// was: "Policy hold: setup".
    #[tokio::test(flavor = "multi_thread")]
    async fn update_policy_swaps_a_running_policy() {
        let r = rig("update", None);
        let s = &r.server;
        let rule = |hi: f64| json!({"name": "hold", "rules": [{"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 1000], "to": [hi, hi]}, "target": {"field": "peak", "panels": [1]}}]});
        let v = body(&s.run_policy(run(json!({"policy": rule(0.2), "duration_s": 2}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(s.engine().live_patch().get(CcTarget::Panel(0), panel::DLPF_PEAK), unit_to_cc(0.2));
        let upd = |v: Value| Parameters(serde_json::from_value::<UpdatePolicyParams>(v).unwrap());
        let bad = s.update_policy(upd(json!({"job_id": id, "policy": {"name": "x", "rules": []}}))).await.unwrap();
        assert!(text(&bad).contains("0 rules") && text(&bad).contains("unchanged"), "{}", text(&bad));
        let steps = || s.engine().read(|st| st.history.recent_labels(9));
        let (before, mut next) = (steps(), rule(0.6));
        next["setup"] = json!({"all_panels": {"reso_intensity": 0.2}});
        let answer = body(&s.update_policy(upd(json!({"job_id": id, "policy": next}))).await.unwrap());
        assert_eq!(s.engine().live_patch().get(CcTarget::Panel(0), panel::RESO_INT), unit_to_cc(0.2), "its setup is laid");
        assert_eq!((steps(), answer.get("setup")), (before, None), "with no undo step, so it names none");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(s.engine().live_patch().get(CcTarget::Panel(0), panel::DLPF_PEAK), unit_to_cc(0.6));
        let other = s.new_session();
        let refused = other.update_policy(upd(json!({"job_id": id, "policy": rule(0.3)}))).await.unwrap();
        assert!(text(&refused).contains("has control"), "{}", text(&refused));
        let job = ended(s, &id).await;
        assert_eq!(job["result"]["content"]["updates"], 1, "{job:#}");
        let gone = s.update_policy(upd(json!({"job_id": id, "policy": rule(0.3)}))).await.unwrap();
        assert!(text(&gone).contains("no running policy"), "{}", text(&gone));
    }

    /// A trajectory rewrites its controls every tick, and with resolution fine its dumps hold
    /// the CCs of the fields it streams, so a policy writing beside it would be overwritten or
    /// dropped. A trajectory starting stops the run, whose stop text names the trajectory, and
    /// run_policy refuses while one plays. The name was seen failing with `overwrites` ignoring
    /// the name it is given: "a trajectory or a MIDI file playback started" in place of
    /// "trajectory riser started". With `stopped_by_playback` naming nothing the run was not
    /// stopped at all and ended at its length, its report's `stopped` null.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_trajectory_stops_a_policy_and_a_policy_waits_for_a_trajectory() {
        let r = rig("trajectory", None);
        let s = &r.server;
        let keys = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let riser: ps3300_core::trajectory::TrajectorySpec = serde_json::from_value(json!({"name": "riser", "duration_ms": 1000,
            "keyframes": [{"time_norm": 1.0, "patch_target": {"panel_1": {"reso_1": 0.8}}}]}))
        .unwrap();
        let v = body(&s.run_policy(run(json!({"policy": keys.clone(), "duration_s": 3}))).await.unwrap());
        tokio::time::sleep(Duration::from_millis(150)).await;
        s.engine().play_trajectory(&riser).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap();
        assert!(stopped.starts_with("the policy stopped: trajectory riser started, and it rewrites the sound every tick"), "{job:#}");

        let takes = s.budget().takes_used;
        let refused = s.run_policy(run(json!({"policy": keys, "duration_s": 3}))).await.unwrap();
        assert!(refused.is_error == Some(true) && text(&refused).contains("trajectory riser is playing"), "{}", text(&refused));
        assert_eq!(s.budget().takes_used, takes, "a refusal charges nothing");
        s.engine().stop_and_panic();
    }

    /// A trajectory the engine refuses stops no run. On a synth in single-channel mode one with a
    /// note aimed at a panel is refused, and the policy that was running goes on to its own
    /// length, its report's `stopped` null. Seen failing with the engine putting the run's fields
    /// back before it refused the trajectory: the run failed, and its stop text began "the policy
    /// stopped: trajectory aimed started" for a trajectory that never played.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_trajectory_refused_for_its_panel_notes_stops_no_policy() {
        let r = rig_with("trajectory-refused", None, |c| c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false });
        let s = &r.server;
        let aimed: ps3300_core::trajectory::TrajectorySpec = serde_json::from_value(json!({"name": "aimed", "duration_ms": 1000,
            "keyframes": [{"time_norm": 1.0, "patch_target": {"panel_1": {"reso_1": 0.8}}}],
            "audition_notes": [{"time_norm": 0.0, "notes": [60], "panel": 2}]}))
        .unwrap();
        let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 1.5}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!s.engine().status().layout.multi_channel, "the synth is in single-channel mode");
        let refused = s.engine().play_trajectory(&aimed).unwrap_err();
        assert_eq!(refused.to_string(), ps3300_core::trajectory::TrajectoryError::PanelNeedsMultiChannel.to_string());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        assert!(job["result"]["content"]["stopped"].is_null(), "{job:#}");
        assert!(job["result"]["content"]["ran_s"].as_f64().unwrap() >= 1.4, "the run reached its length: {job:#}");
    }

    /// A patch to start a restore test from: every panel's RESONANCE INT at 0.3 and PEAK at 0.4,
    /// every mixer channel on at 0.7. Returns the live patch it leaves.
    fn start_patch(s: &Ps3300McpServer) -> ps3300_core::hardware::HardwarePatch {
        let partial: ps3300_core::semantic::PartialSemanticPatch = serde_json::from_value(json!({
            "all_panels": {"reso_intensity": 0.3, "peak": 0.4, "cutoff": 0.5},
            "mixer": {"ch1_on": true, "ch2_on": true, "ch3_on": true, "ch1_volume": 0.7, "ch2_volume": 0.7, "ch3_volume": 0.7}}))
        .unwrap();
        s.engine().write(|st| st.apply_semantic("start", &partial));
        s.engine().live_patch()
    }

    /// The fields of `before` that differ in the live patch now, by name.
    fn moved_from(s: &Ps3300McpServer, before: &ps3300_core::hardware::HardwarePatch) -> Vec<String> {
        s.engine().live_patch().diff(before).map(|(t, cc, _)| policy::field_name(t, cc)).collect()
    }

    /// The last value the fake synth got for mixer CC `cc`.
    fn last_mixer_cc(fake: &FakeSynth, cc: u8) -> Option<u8> {
        ccs_after(fake, Instant::now() - Duration::from_secs(3600)).iter().rev().find(|c| c.1 == 0 && c.2 == cc).map(|c| c.3)
    }

    /// Waits for the worker's flush to send what the live patch holds.
    async fn flushed() {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    /// The talkbox on a silent mic, as on 2026-12-11: the voice level holds every volume at 0 and
    /// the setup raises RESONANCE INT. When the run ends at its length, every field it moved is
    /// back at its value from before the run, in the live patch and on the wire, and the mixer
    /// switches it never wrote stay on. Seen failing with the restore off: the three volumes
    /// stayed at 0 and RESONANCE INT at 0.85.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_that_ends_at_its_length_puts_back_every_field_it_moved() {
        let r = rig("restore-end", Some((vec![0.0; 48_000], 48_000)));
        let s = &r.server;
        let before = start_patch(s);
        let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 1}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let during = moved_from(s, &before);
        for f in ["mixer.ch1_volume", "mixer.ch2_volume", "mixer.ch3_volume", "panel_1.reso_intensity"] {
            assert!(during.iter().any(|d| d == f), "the run moved {f}: {during:?}");
        }
        assert_eq!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH1_VOLUME), 0, "a silent voice holds the volume at 0");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
        flushed().await;
        for p in 0..3 {
            assert_eq!(last_mixer_cc(&r.fake, mixer::CH_VOLUME[p]), Some(before.get(CcTarget::Mixer, mixer::CH_VOLUME[p])), "volume {p} on the wire");
            assert!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH_ON[p]) >= 64, "channel {p} stays on");
        }
        let restored = &job["result"]["content"]["restored"];
        assert_eq!(restored["when"], "as the run stopped", "{job:#}");
        assert!(restored["put_back"].as_array().unwrap().len() >= 6, "{job:#}");
    }

    /// cancel_job puts back every field the run moved, its setup included, at the PANIC. Seen
    /// failing with the restore off: cutoff stayed where the ramp left it and PEAK at 0.8.
    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_job_puts_back_every_field_the_run_moved() {
        let r = rig("restore-cancel", None);
        let s = &r.server;
        let before = start_patch(s);
        let policy = json!({"name": "ramp", "setup": {"all_panels": {"peak": 0.8}}, "rules": [{"id": "t", "input": "time_s",
            "smoothing_ms": 0, "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [2]}}]});
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(moved_from(s, &before).contains(&"panel_2.cutoff".to_string()), "{:?}", moved_from(s, &before));
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
        assert!(job["result"]["content"]["restored"]["when"].as_str().unwrap().contains("PANIC"), "{job:#}");
        flushed().await;
        let wire = ccs_after(&r.fake, Instant::now() - Duration::from_secs(3600));
        let last_cutoff = wire.iter().rev().find(|c| c.1 == 1 && c.2 == panel::DLPF_CUTOFF).map(|c| c.3);
        assert_eq!(last_cutoff, Some(before.get(CcTarget::Panel(1), panel::DLPF_CUTOFF)), "cutoff on the wire");
    }

    /// The window taking control puts the run's fields back except the one the person turned,
    /// which stays where they left it. Seen failing with the restore off: PEAK stayed at the
    /// run's 0.9.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_taking_control_puts_back_all_but_the_knob_the_person_turned() {
        let r = rig("restore-window", None);
        let s = &r.server;
        let before = start_patch(s);
        let hold = |field: &str, to: f64| json!({"id": field, "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 1000], "to": [to, to]}, "target": {"field": field, "panels": [1]}});
        let policy = json!({"name": "hold", "rules": [hold("cutoff", 0.9), hold("peak", 0.9)]});
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The person turns CUTOFF: the knob's value lands, then the window takes control.
        s.engine().write(|st| st.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, 20));
        s.engine().window_took_control("CUTOFF knob");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(moved_from(s, &before), vec!["panel_1.cutoff".to_string()], "{job:#}");
        assert_eq!(s.engine().live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 20, "the person's CUTOFF stands");
        assert_eq!(job["result"]["content"]["restored"]["kept"][0]["field"], "panel_1.cutoff", "{job:#}");
    }

    /// A run that moves every volume all the time, as a Stage mode does with a voice on the mic. A
    /// sound loaded meanwhile, and then a knob turned, are what the stop goes back to, the fields
    /// the run wrote again included. Seen failing with `RunRestore::follow` and `follow_load`
    /// doing nothing: the new sound was left with the old one's volumes, as on 2026-12-18, when
    /// a preset loaded during Sing played silent after it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sound_loaded_during_a_run_is_whole_when_it_stops() {
        let r = rig("restore-load", None);
        let s = &r.server;
        let mut old = start_patch(s);
        let policy = json!({"name": "moving", "setup": {"all_panels": {"reso_intensity": 0.8}}, "rules": [{"id": "v", "input": "time_s",
            "smoothing_ms": 0, "map": {"kind": "linear", "from": [0, 2], "to": [0, 0.3]}, "target": {"field": "ch_volume", "panels": [1, 2, 3]}}]});
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 2}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The new sound: other volumes, but RESONANCE INT where the run holds it.
        let held = s.engine().live_patch().get(CcTarget::Panel(0), panel::RESO_INT);
        assert_ne!(held, old.get(CcTarget::Panel(0), panel::RESO_INT), "the run moved RESONANCE INT");
        for ch in 0..3 {
            old.set(CcTarget::Mixer, mixer::CH_VOLUME[ch], 60);
            old.set(CcTarget::Panel(ch as u8), panel::RESO_INT, held);
        }
        let mut new = s.engine().write(|st| {
            st.load_patch("Load preset: New", old.clone());
            st.own_patch()
        });
        assert_eq!(new.get(CcTarget::Mixer, mixer::CH1_VOLUME), 60, "the sound's own volumes are the settings");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_ne!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH1_VOLUME), 60, "the run goes on over the new sound");
        s.engine().write(|st| st.set_cc_live(CcTarget::Mixer, mixer::CH2_VOLUME, 40));
        new.set(CcTarget::Mixer, mixer::CH2_VOLUME, 40);
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(moved_from(s, &new), Vec::<String>::new(), "{job:#}");
    }

    /// A policy that holds every mixer volume at 0, as the talkbox does while the voice is silent.
    fn mute() -> Value {
        json!({"name": "mute", "rules": [{"id": "v", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 1000], "to": [0, 0]}, "target": {"field": "ch_volume", "panels": [1, 2, 3]}}]})
    }

    /// A trajectory starting puts the run's fields back before it reads the patch it starts from,
    /// so it plays from the patch before the run, not from volumes a silent voice left at 0. Seen
    /// failing with the restore off: the trajectory carried the run's volumes of 0 to its end.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_trajectory_starts_from_the_patch_before_the_run() {
        let r = rig("restore-trajectory", None);
        let s = &r.server;
        let before = start_patch(s);
        let riser: ps3300_core::trajectory::TrajectorySpec = serde_json::from_value(json!({"name": "riser", "duration_ms": 300,
            "keyframes": [{"time_norm": 1.0, "patch_target": {"panel_1": {"reso_1": 0.8}}}]}))
        .unwrap();
        let v = body(&s.run_policy(run(json!({"policy": mute(), "duration_s": 10}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH2_VOLUME), 0);
        s.engine().play_trajectory(&riser).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(s.engine().status().trajectory.is_none(), "the riser has ended");
        assert_eq!(moved_from(s, &before), vec!["panel_1.reso_1".to_string()], "only the trajectory's own field moved");
        assert!(job["result"]["content"]["restored"]["when"].as_str().unwrap().contains("trajectory"), "{job:#}");
    }

    /// A MIDI file starting puts the run's fields back before its patch goes in. Seen failing
    /// with the restore off: the three volumes stayed at the run's 0.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_midi_file_starting_puts_back_the_runs_fields() {
        let r = rig("restore-midi", None);
        let s = &r.server;
        let before = start_patch(s);
        let v = body(&s.run_policy(run(json!({"policy": mute(), "duration_s": 10}))).await.unwrap());
        running(s).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH2_VOLUME), 0);
        s.engine().play_sequence(ps3300_core::trajectory::NoteSequence { name: "song".into(), ..Default::default() }, 0).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert!(job["result"]["content"]["restored"]["when"].as_str().unwrap().contains("MIDI file"), "{job:#}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
    }

    /// A MIDI file starting stops the run, and the run's stop text names the file. Seen failing
    /// with `overwrites` ignoring the name it is given: "a trajectory or a MIDI file playback
    /// started".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_stopped_by_a_midi_file_names_the_file() {
        let r = rig("stopped-by-midi", None);
        let s = &r.server;
        let v = body(&s.run_policy(run(json!({"policy": mute(), "duration_s": 10}))).await.unwrap());
        running(s).await;
        let note = ps3300_core::trajectory::TimedNote { start_ms: 0, hold_ms: 1000, note: 60, velocity: 64, panel: None };
        s.engine().play_sequence(ps3300_core::trajectory::NoteSequence { name: "song".into(), notes: vec![note], controls: vec![] }, 0).unwrap();
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_else(|| panic!("the run was not stopped: {job:#}"));
        assert!(stopped.starts_with("the policy stopped: MIDI file song started, and it rewrites the sound every tick"), "{stopped}");
        s.engine().stop_and_panic();
    }

    /// A playback that starts and has ended again between a tick's check and its write is still
    /// named in the run's stop text. The write is refused because the playback's start put the
    /// run's fields back, and by then the status shows nothing: the call before the write plays a
    /// file with no notes, which ends within a tick of the worker, and waits for the status to
    /// drop it. Seen failing with `stopped_by_playback` reading the status alone: "a trajectory or
    /// a MIDI file playback started" in place of "MIDI file quick started".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_playback_gone_from_the_status_before_the_write_is_still_named() {
        let r = rig("playback-gap", None);
        let s = &r.server;
        let engine = s.engine().clone();
        let fired = Arc::new(AtomicBool::new(false));
        let once = fired.clone();
        BEFORE_WRITE.lock().unwrap().push(("playback-gap".to_string(), Arc::new(move || {
            if once.swap(true, Ordering::SeqCst) {
                return;
            }
            engine.play_sequence(ps3300_core::trajectory::NoteSequence { name: "quick".into(), ..Default::default() }, 0).unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while engine.status().midi_playback.is_some() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(2));
            }
        })));
        let mut policy = ramp_policy();
        policy["name"] = json!("playback-gap");
        let v = body(&s.run_policy(run(json!({"policy": policy, "duration_s": 10}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        BEFORE_WRITE.lock().unwrap().retain(|(name, _)| name != "playback-gap");
        assert!(fired.load(Ordering::SeqCst), "the call before the write ran: {job:#}");
        assert!(s.engine().status().midi_playback.is_none(), "the file had ended: {:?}", s.engine().status().midi_playback);
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default();
        assert!(stopped.starts_with("the policy stopped: MIDI file quick started, and it rewrites the sound every tick"), "{job:#}");
    }

    /// Every input the runner reads from its sung notes is on `SHAPING`, found from the enum's
    /// own schema, so an input a later change adds cannot be left off: one that is off it
    /// would count in the run's headline latency, which is for what answers at once. Seen failing
    /// with `voice_attack_ms` and `voice_level_line_dbfs` off the list.
    #[test]
    fn every_sung_input_shapes_and_stays_out_of_the_headline() {
        fn names(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    if let Some(s) = m.get("const").and_then(|c| c.as_str()) {
                        out.push(s.to_string());
                    }
                    if let Some(e) = m.get("enum").and_then(|e| e.as_array()) {
                        out.extend(e.iter().filter_map(|s| s.as_str().map(String::from)));
                    }
                    m.values().for_each(|x| names(x, out));
                }
                serde_json::Value::Array(a) => a.iter().for_each(|x| names(x, out)),
                _ => {}
            }
        }
        let schema = serde_json::to_value(rmcp::schemars::schema_for!(policy::PolicyInput)).unwrap();
        let mut all = Vec::new();
        names(&schema, &mut all);
        let inputs: Vec<policy::PolicyInput> = all.iter().filter_map(|n| serde_json::from_value(json!(n)).ok()).collect();
        assert!(inputs.len() > 30, "read {} inputs from the schema", inputs.len());
        let sung: Vec<_> = inputs.iter().copied().filter(|i| i.from_sung_notes()).collect();
        assert!(sung.contains(&policy::PolicyInput::VoiceSungNote), "{sung:?}");
        let missing: Vec<_> = sung.iter().filter(|i| !SHAPING.contains(i)).collect();
        assert!(missing.is_empty(), "sung inputs not on SHAPING: {missing:?}");
    }

    /// The voice to synth estimate takes the slowest voice rule with its smoothing, and a formant
    /// rule waits for the pitch window's lag, since a formant is read only once a voice is found.
    /// The talkbox's breath, brightness and vibrato shape a sound already sounding and stay out of
    /// it: seen failing with them in, when the talkbox first took them.
    #[test]
    fn the_estimate_takes_the_slowest_voice_rule_with_its_smoothing() {
        let talkbox = Policy::new(policy::talkbox()).unwrap();
        let lags = Some((10.0, 25.0, 17.5, 10.0));
        let l = Latency { samples: vec![10.0], lags, path: slowest_voice_path(lags, &talkbox), ..Default::default() };
        // Formant rules: the pitch window's 25 ms + 8 ms smoothing = 33; the level rule: 10 + 5 = 15.
        // 10 ms pipeline + 33 + 8.2 ms synth.
        assert_eq!(l.json()["estimate_voice_to_synth_ms"], json!(51.2));
        assert_eq!(l.json()["slowest_voice_rule"]["smoothing_ms"], 8.0);
        let keys = Policy::from_json(&json!({"name": "k", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]}))
        .unwrap();
        assert_eq!(slowest_voice_path(lags, &keys), None, "no rule reads the voice");
        assert_eq!(slowest_voice_path(None, &talkbox), None, "no mic is read");
        // Sing: the chord's own path, 8 ms to a pitch and 20 ms of onset, not the 60 ms swell
        // beside it. Seen failing with the slowest of the two taken: 88.2.
        let mut l = Latency { samples: vec![10.0], lags, ..Default::default() };
        l.follow(&Policy::new(policy::sing_mode(0.0)).unwrap());
        assert_eq!(l.json()["estimate_voice_to_synth_ms"], json!(46.2));
    }

    /// The app pipeline, mic sample to CC sent, measured on hardware with the talkbox on
    /// 2026-12-11: 4 to 11 ms (reference/measured-response.md, Phase 3 exit criteria). The tests
    /// below take the top of it.
    const PIPELINE_TOP_MS: f64 = 11.0;

    /// The live analysis lags of a mic at `sr` with voice mode's gate.
    fn lags_at(sr: u32) -> Option<Lags> {
        let live = LiveVoice::new(sr, policy::SM7DB_GATE_DBFS);
        let (level, pitch, formants) = live.centre_lag_ms();
        Some((level, pitch, formants, live.spectrum_lag_ms()))
    }

    /// Voice mode's consonant path on a 48 kHz mic, from its parts: the spectrum's lag (half its
    /// 1024 samples, 10.7 ms) + 5 ms smoothing + the top of the measured pipeline (11 ms) + the
    /// synth's 8.2 ms = 34.9 ms, under the 40 ms budget, and the report lists it beside the slower
    /// formant path. Seen failing with the consonant level given the unvoiced reading's lag (the
    /// pitch window's): its path read 20.4 ms against 15.7.
    #[test]
    fn the_consonant_path_is_estimated_under_the_budget() {
        let voice = Policy::new(policy::voice_mode(0.0)).unwrap();
        let lags = lags_at(48_000);
        let paths = voice_paths(lags, &voice);
        let consonant = paths.iter().find(|p| p.1 == policy::PolicyInput::VoiceConsonantOwnDb).copied().unwrap();
        assert!((consonant.0 - 15.7).abs() < 0.05, "{paths:?}");
        let l = Latency { samples: vec![PIPELINE_TOP_MS], lags, path: slowest_voice_path(lags, &voice), paths, ..Default::default() };
        let json = l.json();
        let estimate = json["voice_paths"].as_array().unwrap().iter().find(|p| p["input"] == "voice_consonant_own_db").unwrap()["estimate_voice_to_synth_ms"].clone();
        assert_eq!(estimate, json!(34.9), "{json:#}");
        assert!(estimate.as_f64().unwrap() < LATENCY_BUDGET_MS);
        assert_ne!(json["slowest_voice_rule"]["input"], "voice_consonant_own_db","the formants are slower: {json:#}");
    }

    /// Voice mode replayed offline through the live reader and the runner, 10 ms tick by tick, on
    /// a synthetic "ah" at -28 dBFS RMS, an "s" at -35 dBFS RMS, and the "ah" again: levels near
    /// the SM7dB take v2 (vowels -25 to -30, "s" -32 to -36 on the live level). The "s" starts at
    /// full level (its generator's 20 ms fade-in cut off), and 2.5 ms into a tick, so the figure
    /// is the path's own and near its worst tick phase; with the fade-in left in, half open came
    /// 27.5 ms after the onset and the first rise 17.5 ms. RIGHT's volume reaches half its ceiling
    /// within a time that, with the top of the measured pipeline and the synth's 8.2 ms, stays
    /// under the 40 ms budget (17.5 + 11 + 8.2 = 36.7 ms); it is back at 0 within 30 ms of the
    /// vowel's return; and it never opens on either vowel.
    #[test]
    fn the_simulated_consonant_path_opens_right_within_the_budget() {
        use ps3300_audio::voice::synthetic;
        let sr = 48_000u32;
        let at = |x: Vec<f32>, dbfs: f32| {
            let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            x.into_iter().map(|v| v * 10f32.powf(dbfs / 20.0) / rms).collect::<Vec<f32>>()
        };
        // Off the tick grid, so the onset falls inside a tick.
        let (onset, s_len) = (0.4025f64, 0.3f64);
        let mut x = at(synthetic::vowel(sr, onset as f32, 48.0, &synthetic::AH), -28.0);
        let fade = sr as usize / 50;
        let s = synthetic::fricative(sr, s_len as f32 + 0.02, synthetic::S.0, synthetic::S.1, 1.0);
        x.extend(at(s[fade..].to_vec(), -35.0));
        x.extend(at(synthetic::vowel(sr, 0.4, 48.0, &synthetic::AH), -28.0));
        let s_end = onset + s_len;
        let policy = Policy::new(policy::voice_mode(0.0)).unwrap();
        let reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
        let mut runner = Runner::new(policy);
        let mut live = ps3300_core::hardware::HardwarePatch::default();
        let n = reader.window_len();
        let (mut right, mut trace) = (0u8, Vec::new());
        for k in 1.. {
            let t = k as f64 / TICK_HZ;
            let end = (t * f64::from(sr)) as usize;
            if end > x.len() {
                break;
            }
            let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
            if end >= n {
                let (f, bands) = reader.read_with_bands(&x[end - n..end], runner.policy().voice_bands());
                voice_inputs(&f, bands, &mut inputs);
            }
            for w in runner.tick(t, &inputs, &live) {
                live.set(w.target, w.cc, w.value);
                if (w.target, w.cc) == (CcTarget::Mixer, mixer::CH_VOLUME[2]) {
                    right = w.value;
                }
            }
            trace.push((t, right));
        }
        let half = unit_to_cc(policy::HISS_VOLUME_MAX) / 2;
        let opened = trace.iter().find(|&&(t, v)| t >= onset && v >= half).map(|&(t, _)| t).unwrap_or(f64::MAX);
        let estimate = (opened - onset) * 1000.0 + PIPELINE_TOP_MS + SYNTH_RESPONSE_MS;
        assert!(estimate < LATENCY_BUDGET_MS, "onset to half open {:.1} ms, estimate {estimate:.1} ms: {trace:?}", (opened - onset) * 1000.0);
        let shut = trace.iter().find(|&&(t, v)| t >= s_end && v == 0).map(|&(t, _)| t).unwrap_or(f64::MAX);
        assert!((shut - s_end) * 1000.0 < 30.0, "back at 0 {:.1} ms after the vowel returned: {trace:?}", (shut - s_end) * 1000.0);
        let on_vowel: Vec<&(f64, u8)> = trace.iter().filter(|&&(t, v)| (t < onset || t > shut) && v > 0).collect();
        assert!(on_vowel.is_empty(), "RIGHT opened on a vowel: {on_vowel:?}");
    }

    /// update_policy refuses a voice policy for a run started without a mic, and a run whose loop
    /// has stopped while its slot is still kept (between the loop's end and the slot's removal);
    /// neither applies the setup. A slot whose run ended before it was kept is not kept.
    #[tokio::test(flavor = "multi_thread")]
    async fn update_policy_refuses_what_the_run_cannot_take() {
        let r = rig("update-gaps", None);
        let s = &r.server;
        let keys = json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}],
            "setup": {"all_panels": {"peak": 0.3}}});
        let voice = json!({"name": "voice", "rules": [{"id": "v", "input": "voice_level_dbfs",
            "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}],
            "setup": {"all_panels": {"peak": 0.8}}});
        let v = body(&s.run_policy(run(json!({"policy": keys.clone(), "duration_s": 1}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let upd = |v: Value| Parameters(serde_json::from_value::<UpdatePolicyParams>(v).unwrap());
        // The setups below would move PEAK, which no rule moves.
        let peak = || s.engine().live_patch().get(CcTarget::Panel(1), panel::DLPF_PEAK);
        let before = peak();
        assert_eq!(before, unit_to_cc(0.3));

        let no_mic = s.update_policy(upd(json!({"job_id": id, "policy": voice}))).await.unwrap();
        assert!(no_mic.is_error == Some(true) && text(&no_mic).contains("without a mic input"), "{}", text(&no_mic));
        assert_eq!(peak(), before, "no setup for a refused update");

        let stale = new_slot(false, false);
        s.policies().insert("job-stale", stale.clone());
        assert!(end_slot(&stale).is_none());
        let mut other = keys.clone();
        other["setup"] = json!({"all_panels": {"peak": 0.8}});
        let late = s.update_policy(upd(json!({"job_id": "job-stale", "policy": other}))).await.unwrap();
        assert!(late.is_error == Some(true) && text(&late).contains("has stopped"), "{}", text(&late));
        assert_eq!(peak(), before, "no setup for a run that has stopped");

        let early = new_slot(false, false);
        end_slot(&early);
        s.policies().insert("job-early", early);
        assert!(s.policies().get("job-early").is_none(), "a slot whose run already ended is not kept");
        ended(s, &id).await;
    }

    /// A launch refused after admit, here by a direct recording that started after
    /// take_in_progress looked, charges the governor nothing and leaves the patch as it was.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_launch_refused_after_admit_charges_and_changes_nothing() {
        let r = rig("late-refusal", None);
        let s = &r.server;
        let policy = Policy::from_json(&json!({"name": "keys", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}],
            "setup": {"all_panels": {"peak": 0.3}}}))
        .unwrap();
        let recording = s.admit(Use::Record(Duration::from_secs(1))).unwrap();
        let (takes, sound) = (s.budget().takes_used, s.budget().sound_used_s);
        let (patch, labels) = (s.engine().live_patch(), s.engine().read(|st| st.history.recent_labels(3)));
        let duration = Duration::from_secs(30);
        let admitted = s.admit(Use::Play(duration)).unwrap();
        assert_eq!(s.budget().takes_used, takes + 1, "admit charged the run");
        let e = s.start_policy(Some(&admitted), policy, duration, StartReads::default()).unwrap_err();
        assert!(e.contains("recording the audio input"), "{e}");
        assert_eq!((s.budget().takes_used, s.budget().sound_used_s), (takes, sound), "the refusal took the charge back");
        assert_eq!(s.engine().live_patch(), patch, "no setup edit");
        assert_eq!(s.engine().read(|st| st.history.recent_labels(3)), labels);
        assert!(s.jobs().running().is_none());
        drop(recording);
    }

    /// A bad call, another session's lease, a full governor or a running job refuse before anything
    /// is charged or played; dry_run returns the policy written out.
    #[tokio::test(flavor = "multi_thread")]
    async fn run_policy_refuses_before_anything_plays() {
        let r = rig("refuse", None);
        let s = &r.server;
        let refused = |res: CallToolResult, why: &str| assert!(res.is_error == Some(true) && text(&res).contains(why), "{why}: {}", text(&res));
        refused(s.run_policy(run(json!({}))).await.unwrap(), "exactly one");
        refused(s.run_policy(run(json!({"factory": "kazoo"}))).await.unwrap(), "no factory policy");
        refused(s.run_policy(run(json!({"factory": "talkbox", "duration_s": 601}))).await.unwrap(), "duration_s");
        let voice = json!({"name": "voice", "rules": [{"id": "v", "input": "voice_level_dbfs",
            "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}]});
        refused(s.run_policy(run(json!({"policy": voice}))).await.unwrap(), "no mic input");
        refused(s.run_policy(run(json!({"policy": {"name": "x", "rules": [{"id": "a", "input": "time_s",
            "map": {"kind": "follow"}, "target": {"field": "reso_1", "panels": [1]}}]}}))).await.unwrap(), "follow needs a Hz input");
        let dry = body(&s.run_policy(run(json!({"factory": "talkbox", "dry_run": true}))).await.unwrap());
        assert_eq!(dry["policy"]["name"], "talkbox");
        assert_eq!(dry["plan"]["most_ccs_per_tick"], 35, "the hiss's 29 and the register switches' 6");
        let keys = json!({"name": "k", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let other = Claimant { id: 999_997, label: "MCP session 999997 (other)".into() };
        s.engine().claim_control(&other, true, Duration::ZERO).unwrap();
        refused(s.run_policy(run(json!({"policy": keys.clone(), "duration_s": 5}))).await.unwrap(), "other");
        s.engine().release_control(other.id);
        let tight = Ps3300McpServer::with_hub(None, s.engine().clone(), PresetLibrary::new(r.dir.join("p2")), s.hub().clone())
            .with_governor(Budget { sound: Duration::from_secs(3), ..Budget::default() });
        refused(tight.run_policy(run(json!({"policy": keys.clone(), "duration_s": 5}))).await.unwrap(), "longer than");
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().list().is_empty(), "nothing started");
        let v = body(&s.run_policy(run(json!({"policy": keys.clone(), "duration_s": 5}))).await.unwrap());
        refused(s.run_policy(run(json!({"policy": keys, "duration_s": 5}))).await.unwrap(), "one job runs at a time");
        assert_eq!(s.budget().takes_used, 1, "the refused second run was not charged");
        s.engine().stop_and_panic();
        ended(s, v["job_id"].as_str().unwrap()).await;
    }

    /// A policy that reads the synth's own output is refused with no synth input in the hub, and
    /// update_policy refuses to swap one into a run started without it. With a synthetic synth
    /// input open, the run reads the level the synth plays, names the input in its result, moves
    /// a field by it and puts the field back at the end. Seen failing with `policy_can_start`
    /// looking only at the mic: the run started with no input to read and its synth rules sat
    /// silent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_synth_policy_needs_the_synth_input_and_runs_against_it() {
        let r = rig("synth-read", None);
        let s = &r.server;
        let refused = |res: CallToolResult, why: &str| assert!(res.is_error == Some(true) && text(&res).contains(why), "{why}: {}", text(&res));
        let echo = json!({"name": "echo", "rules": [{"id": "sv", "input": "synth_level_dbfs", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [-60, -20], "to": [0, 0.5]}, "target": {"field": "ch_volume", "panels": [1]}, "max_rate_hz": 100}]});
        refused(s.run_policy(run(json!({"policy": echo.clone(), "duration_s": 5}))).await.unwrap(), "no synth input open");

        // A run started without a synth input refuses to swap a synth-reading policy in.
        let plain = json!({"name": "plain", "rules": [{"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [2]}, "max_rate_hz": 100}]});
        let v = body(&s.run_policy(run(json!({"policy": plain, "duration_s": 1}))).await.unwrap());
        running(s).await;
        let upd = |v: Value| Parameters(serde_json::from_value::<UpdatePolicyParams>(v).unwrap());
        refused(s.update_policy(upd(json!({"job_id": v["job_id"], "policy": echo.clone()}))).await.unwrap(), "reads the synth's own output");
        ended_within(s, v["job_id"].as_str().unwrap(), 8).await;

        // A synthetic synth input held at 0.1 of full scale: -20 dBFS, the top of the rule's map.
        let (input, mut w) = HubInput::synthetic("Synth echo", 0, 8000);
        w.push(&[0.1; 160]);
        s.hub().insert(Role::Synth, input);
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 160u64;
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * 8000.0) as u64 + 160 {
                    w.push(&[0.1; 160]);
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let was = s.engine().live_patch().get(CcTarget::Mixer, mixer::CH_VOLUME[0]);
        let v = body(&s.run_policy(run(json!({"policy": echo, "duration_s": 3}))).await.unwrap());
        assert!(v["synth_input"].is_object(), "the result names the synth input: {v:#}");
        running(s).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let now = s.engine().live_patch().get(CcTarget::Mixer, mixer::CH_VOLUME[0]);
        assert_ne!(now, was, "the rule moved the volume");
        assert!((50..=70).contains(&now), "the volume sits at the rule's 0.5 (about cc 64): {now} from {was}");
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let last = &job["result"]["content"]["last_inputs"];
        let got = last["synth_level_dbfs"].as_f64().unwrap_or(f64::NAN);
        assert!((got + 20.0).abs() < 2.0, "the level read about -20 dBFS: {last:#}");
        assert_eq!(s.engine().live_patch().get(CcTarget::Mixer, mixer::CH_VOLUME[0]), was, "put back at the end");
        r.stop.store(true, Ordering::SeqCst);
    }

    /// Note messages the fake synth got after `since`, as (status, note, velocity).
    fn notes_after(fake: &FakeSynth, since: Instant) -> Vec<(u8, u8, u8)> {
        fake.received_timed()
            .into_iter()
            .filter(|(at, m)| *at >= since && m.len() == 3 && matches!(m[0] & 0xF0, 0x80 | 0x90))
            .map(|(_, m)| (m[0], m[1], m[2]))
            .collect()
    }

    /// A synthetic "s", one second, looped by the rig.
    fn s_fixture() -> (Vec<f32>, u32) {
        let (centre, bw) = ps3300_audio::voice::synthetic::S;
        (ps3300_audio::voice::synthetic::fricative(48_000, 1.0, centre, bw, 1.0), 48_000)
    }

    /// Note messages the fake synth got after `since`, as (time, status, note, velocity).
    fn notes_timed(fake: &FakeSynth, since: Instant) -> Vec<(Instant, u8, u8, u8)> {
        fake.received_timed()
            .into_iter()
            .filter(|(at, m)| *at >= since && m.len() == 3 && matches!(m[0] & 0xF0, 0x80 | 0x90))
            .map(|(at, m)| (at, m[0], m[1], m[2]))
            .collect()
    }

    /// Voice mode on the "ah", from start to its length: the setup puts RIGHT at volume 0 on the
    /// wire before the cluster 84 to 95 starts on channel 3; the cluster then sounds with no
    /// note-off until the run ends, and is released at the end; a key held on the keyboard sounds
    /// on CENTER (channel 2) and never on RIGHT; LEFT and CENTER follow their bands; and at the
    /// end every field is back, RIGHT's hiss setup among them. Seen failing with the held notes
    /// left out of the runner (no note on channel 3), and with the setup's restore entry skipped
    /// (nine fields stayed moved, panel_3.mg1_waveform and panel_3.sg_mod_on among them).
    #[tokio::test(flavor = "multi_thread")]
    async fn voice_mode_holds_the_cluster_for_the_whole_run_and_puts_right_back() {
        let r = rig("voice-mirror", Some(vowel_fixture()));
        let s = &r.server;
        let before = start_patch(s);
        flushed().await;
        let started = Instant::now();
        let v = body(&s.run_policy(run(json!({"factory": "voice", "duration_s": 1.5}))).await.unwrap());
        assert_eq!(v["plan"]["mirror_keys_to_panels"], json!([2]), "{v:#}");
        running(s).await;
        r.fake.play_key(60, true);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let during = notes_timed(&r.fake, started);
        let cluster: Vec<&(Instant, u8, u8, u8)> = during.iter().filter(|m| m.1 & 0x0F == 2).collect();
        let ons: Vec<u8> = cluster.iter().filter(|m| m.1 == 0x92 && m.3 > 0).map(|m| m.2).collect();
        assert_eq!(ons, (84..=95).collect::<Vec<u8>>(), "the cluster on RIGHT, and no mirrored key there: {during:?}");
        let mirrored: Vec<(u8, u8, u8)> = during.iter().filter(|m| m.2 == 60).map(|m| (m.1, m.2, m.3)).collect();
        assert_eq!(mirrored, vec![(0x91, 60, 64)], "channel 2 only");
        let silent = ccs_after(&r.fake, started).into_iter().find(|c| c.1 == 0 && c.2 == mixer::CH_VOLUME[2] && c.3 == 0).map(|c| c.0);
        assert!(silent.is_some_and(|at| at <= cluster[0].0), "RIGHT's volume 0 reaches the wire before the cluster: {silent:?}");
        let moved = moved_from(s, &before);
        for f in ["mixer.ch1_volume", "panel_2.reso_1", "panel_3.mg1_waveform", "panel_3.sg_mod_on", "panel_3.scale", "panel_3.reso_intensity"] {
            assert!(moved.iter().any(|m| m == f), "{f}: {moved:?}");
        }
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "done", "{job:#}");
        flushed().await;
        let held_until = notes_timed(&r.fake, started).into_iter().find(|m| m.1 & 0x0F == 2 && (m.1 & 0xF0 == 0x80 || m.3 == 0)).map(|m| m.0.duration_since(started));
        assert!(held_until.is_some_and(|d| d >= Duration::from_millis(1400)), "no cluster note-off before the end: first at {held_until:?}");
        let after = notes_after(&r.fake, started);
        for k in (84..=95).chain([60]) {
            let ch = if k == 60 { 0x81 } else { 0x82 };
            assert!(after.contains(&(ch, k, 0)), "{k} released: {after:?}");
        }
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
        let released = job["result"]["content"]["restored"]["notes_released"].as_array().unwrap().len();
        assert_eq!(released, 13, "{job:#}");
        r.fake.play_key(60, false);
    }

    /// A voice profile kept before the readings changed (two lines, the second the crest factor's,
    /// and a pitch count) is refused, and so is one with three lines and a pitch count or with
    /// counts that differ; one in today's form reads back as it was. Seen
    /// failing with unknown fields allowed (the second was used) and with the counts unchecked.
    #[test]
    fn a_voice_profile_in_the_old_form_is_refused() {
        let dir = std::env::temp_dir().join(format!("ps3300-old-profile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mic.json");
        let read = |v: Value| {
            std::fs::write(&file, v.to_string()).unwrap();
            read_voice_profile(&file)
        };
        let line = [900.0, 54_000.0, 3_250_000.0, 4_000.0, 20_000.0, 240_000.0];
        assert_eq!(read(json!({"lines": [line, line], "pitches": vec![1; 512]})), None, "the old form");
        assert_eq!(read(json!({"lines": [line, line, line], "pitches": vec![1; 512]})), None, "a field this form does not have");
        let mut other = line;
        other[0] = 800.0;
        assert_eq!(read(json!({"lines": [line, line, other]})), None, "counts that differ");
        assert_eq!(read(json!({"lines": [line, line, line]})), Some(policy::VoiceProfile { lines: [line; 3], habits: None }));
        let mut habits = serde_json::to_value(policy::VoiceHabits { trim_db: 7.0, ..Default::default() }).unwrap();
        assert!(read(json!({"lines": [line, line, line], "habits": habits})).is_some());
        habits["notes"] = json!([1, 2, 3]);
        assert_eq!(read(json!({"lines": [line, line, line], "habits": habits})), None, "a list cut short");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A live Sing run keeps the mic's voice profile, named by the mic, and the next live run on
    /// that mic starts from it; a file that does not read back whole is left alone and the run
    /// starts from the studio singers. Seen failing with the profile read skipped (the second run
    /// said it started from the studio singers).
    ///
    /// The first run's length is 700 ticks made, not 7 s on the machine's clock: a profile needs
    /// 500 readings, a tick that comes late is one the run never makes, and beside 32 busy
    /// processes 7 s held 202 to 388 ticks ("no profile saved", 10 runs of 10).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_run_keeps_its_mics_voice_profile_for_the_next() {
        let r = rig_with("voice-profile", Some(vowel_fixture()), |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let profiles = r.dir.join("voice_profiles");
        let mut s = r.server.clone();
        s.length_in_ticks = true;
        let file = profiles.join("Test_Mic-ch0.json");
        let from = |job: &Value| job["result"]["content"]["sung"]["voicing_started_from"].clone();
        let v = body(&s.run_policy(run(json!({"factory": "sing", "duration_s": 7.0}))).await.unwrap());
        let job = ended_within(&s, v["job_id"].as_str().unwrap(), 120).await;
        assert_eq!(job["state"], "done", "{job:#}");
        assert_eq!(from(&job), "the studio singers", "{job:#}");
        // A run that heard too few readings saves no file, so the job says how many ticks it missed.
        let saved = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("no profile saved ({e}) after {job:#}"));
        let kept: policy::VoiceProfile = serde_json::from_str(&saved).unwrap();
        assert!(kept.is_sound() && kept.readings() >= policy::VOICE_PROFILE_MIN_READINGS, "{}", kept.readings());
        assert!(kept.habits.is_some_and(|h| h.note_levels.iter().sum::<u32>() > 0), "the level and range are kept too");
        let v = body(&s.run_policy(run(json!({"factory": "sing", "duration_s": 1.0}))).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(from(&job), "your voice profile", "{job:#}");
        std::fs::write(&file, "{\"lines\": 3}").unwrap();
        let v = body(&s.run_policy(run(json!({"factory": "sing", "duration_s": 1.0}))).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        assert_eq!(from(&job), "the studio singers", "{job:#}");
    }

    /// The first frame sets the last sent CC. At sensitivity 0, -38.7 dBFS
    /// puts it at 37. A louder frame maps to 38.1, inside the two-step
    /// hysteresis. Starting loud instead sends 38 straight away.
    #[test]
    fn chirp_keeps_a_rejected_room_out_of_its_s_switch() {
        let mut runner = Runner::new(Policy::new(policy::chirp_mode(policy::STAGE_SENSITIVITY_DB)).unwrap());
        let gate = runner.policy().voice_gate_dbfs();
        let mut reader = LiveVoice::new(48_000, gate);
        let mut seed = 12_345u32;
        let samples: Vec<f32> = (0..8 * 48_000).map(|i| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
            let db = -47.0 + 8.0 * (i as f32 / 48_000.0 * std::f32::consts::PI).sin();
            noise * 1.73 * 10f32.powf(db / 20.0)
        }).collect();
        let start = 230 * 480;
        let mut room = VoiceGate::knowing(&samples[..start], 48_000);
        let mut live = HardwarePatch::default();
        for i in 0..520 {
            let noise = i < 500;
            let end = start + 480 * i;
            reader.set_trim_db(runner.trim_db());
            let (mut frame, mut bands) = reader.read_with_bands(&samples[end - reader.window_len()..end], runner.policy().voice_bands());
            if !noise {
                frame = LiveVoiceFrame { level_dbfs: -24., consonant_dbfs: -27., burst_dbfs: -27., unvoiced: true, ..Default::default() };
            }
            let heard = room.hear(&mut frame, &mut bands, runner.trim_db(), gate, false);
            assert_eq!(heard.over_db < 0.0, noise, "tick {i} {heard:?}");
            let t = i as f64 / TICK_HZ;
            let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
            voice_inputs(&frame, bands, &mut inputs);
            for w in runner.tick(t, &inputs, &live) {
                live.set(w.target, w.cc, w.value);
            }
            if noise {
                assert_eq!(mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc)), [0; 3], "mixer at tick {i} with {heard:?}, {frame:?}");
                assert!(runner.sounding().is_empty(), "a chirp started below the room gate");
            }
        }
        assert!(live.get(CcTarget::Mixer, mixer::CH_VOLUME[2]) > 0);
        assert!(!runner.sounding().is_empty(), "a loud consonant still starts a chirp");
    }

    #[test]
    fn right_hiss_can_stay_one_step_under_the_ceiling() {
        let ceiling = unit_to_cc(policy::HISS_VOLUME_MAX);
        let response = |first: f32| {
            let mut runner = Runner::new(Policy::new(policy::voice_mode(0.0)).unwrap());
            let mut live = HardwarePatch::default();
            let mut levels = Vec::new();
            for (k, level) in [first, -34.0, -34.0, -34.0].into_iter().enumerate() {
                let t = k as f64 / TICK_HZ;
                let inputs = PolicyInputs {
                    time_s: t,
                    level_dbfs: Some(-30.0),
                    consonant_dbfs: Some(level),
                    unvoiced: Some(1.0),
                    hf_centroid_hz: Some(7300.),
                    band_dbfs: vec![-58., -49.],
                    ..Default::default()
                };
                for w in runner.tick(t, &inputs, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                levels.push(live.get(CcTarget::Mixer, mixer::CH_VOLUME[2]));
            }
            levels
        };
        assert_eq!(response(-34.0), [ceiling; 4]);
        assert_eq!(response(-38.7), [ceiling - 1; 4]);
    }

    /// Voice mode on an "s": RIGHT opens to within one step of its ceiling on the held cluster, its
    /// resonators go high, and a PANIC puts every switch, selector and knob back and the run
    /// lists the 12 notes released. Seen failing with the held notes' note-offs skipped by the
    /// restore: none was listed.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_hiss_opens_on_an_s_and_a_panic_puts_it_all_back() {
        let r = rig("voice-hiss", Some(s_fixture()));
        let s = &r.server;
        let before = start_patch(s);
        flushed().await;
        let started = Instant::now();
        let v = body(&s.run_policy(run(json!({"factory": "voice", "duration_s": 10}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        // Observe both controls at the port. A 37 can persist indefinitely
        // (see right_hiss_can_stay_one_step_under_the_ceiling).
        let deadline = Instant::now() + Duration::from_secs(2);
        let target = unit_to_cc(policy::HISS_VOLUME_MAX);
        let high = unit_to_cc(policy::HISS_RESO_KNOB[1]);
        loop {
            let sent = ccs_after(&r.fake, started);
            let mut volume = None;
            let mut reso = None;
            for (_, ch, cc, value) in sent {
                if ch == 0 && cc == mixer::CH_VOLUME[2] {
                    assert!(value <= target, "RIGHT exceeded its ceiling: {value} > {target}");
                    volume = Some(value);
                } else if ch == 2 && cc == panel::RESO_2 {
                    reso = Some(value);
                }
            }
            // The first level can arrive before the scheduled 20 ms cluster.
            let starts = notes_after(&r.fake, started).iter().filter(|m| m.0 == 0x92 && m.2 > 0).count();
            if volume.is_some_and(|v| v >= target - 1) && reso == Some(high) && starts >= policy::HISS_KEYS.len() {
                break;
            }
            assert!(Instant::now() < deadline, "RIGHT expected volume {}..={target}, resonator {high} and 12 starts, last {volume:?}, {reso:?}, {starts}", target - 1);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let ons: Vec<u8> = notes_after(&r.fake, started).iter().filter(|m| m.0 == 0x92 && m.2 > 0).map(|m| m.1).collect();
        assert_eq!(ons, (84..=95).collect::<Vec<u8>>(), "the cluster on RIGHT");
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
        let released = job["result"]["content"]["restored"]["notes_released"].as_array().unwrap().len();
        assert_eq!(released, 12, "{job:#}");
    }

    /// Voice mode plays notes on CENTER and RIGHT, which single-channel mode cannot address: it
    /// is refused before anything plays or is charged. Seen failing without the check: the run
    /// started.
    #[tokio::test(flavor = "multi_thread")]
    async fn voice_mode_needs_multi_channel_mode() {
        let r = rig_with("voice-single", Some(vowel_fixture()), |c| c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false });
        let s = &r.server;
        let res = s.run_policy(run(json!({"factory": "voice", "duration_s": 5}))).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("multi-channel"), "{}", text(&res));
        assert!(s.jobs().list().is_empty() && s.budget().takes_used == 0, "nothing started or charged");
    }

    /// chirp_voice on the looped "ah", through run_policy and the fake synth: the voice starts
    /// Chirp's home key, 90, on LEFT (channel 1) and the character moves LEFT's volume and
    /// COARSE. The run is then stopped mid-phrase, twice:
    /// - by the speaker saver turned off, which sends no PANIC: the run's own note-off for the key
    ///   reaches the synth on channel 1;
    /// - by a cancel with its PANIC.
    ///
    /// Each time the job lists the key as released and every field is back. The note-offs and the
    /// list are the restore's, which every run's notes pass through (`Engine::write_restorable`).
    /// Seen failing with the runner's stand-in for the switch's key taken out, so the key
    /// sounded and nothing performed: "the character moves LEFT: volume {0}, COARSE {}".
    #[tokio::test(flavor = "multi_thread")]
    async fn chirp_voice_holds_its_key_while_the_voice_sounds_and_a_stop_lets_it_go() {
        let r = rig("chirp-voice", Some(vowel_fixture()));
        let s = &r.server;
        let home = ps3300_core::character::chirp().home_key();
        assert_eq!(home, 90);
        let before = start_patch(s);
        flushed().await;
        for by_panic in [false, true] {
            let started = Instant::now();
            let v = body(&s.run_policy(run(json!({"factory": "chirp_voice", "duration_s": 60}))).await.unwrap());
            assert_eq!(v["plan"]["character_by_switch"], json!({"switch": "voice", "key": home}), "{v:#}");
            let id = v["job_id"].as_str().unwrap().to_string();
            running(s).await;
            let key_on = || notes_after(&r.fake, started).iter().any(|m| m.0 == 0x90 && m.1 == home && m.2 > 0);
            let until = Instant::now() + Duration::from_secs(20);
            while !key_on() && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(key_on(), "the voice starts key {home} on LEFT: {:?}", notes_after(&r.fake, started));
            tokio::time::sleep(Duration::from_millis(1000)).await;
            let sent = ccs_after(&r.fake, started);
            let values = |cc: u8| sent.iter().filter(|c| c.1 == 0 && c.2 == cc).map(|c| c.3).collect::<std::collections::BTreeSet<u8>>();
            let (volume, coarse) = (values(mixer::CH_VOLUME[0]), values(panel::SG_COARSE));
            assert!(volume.len() > 2 && coarse.len() > 2, "the character moves LEFT: volume {volume:?}, COARSE {coarse:?}");
            let at = r.fake.received().len();
            if by_panic {
                s.jobs().cancel(&id);
                s.engine().stop_and_panic();
            } else {
                s.engine().write(|st| st.limiter.speaker_saver = false);
            }
            let job = ended(s, &id).await;
            flushed().await;
            let after = r.fake.received_since(at);
            let let_go = after.iter().any(|m| m.len() == 3 && m[1] == home && (m[0] == 0x80 || (m[0] == 0x90 && m[2] == 0)));
            let panicked = after.iter().any(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == 123);
            assert_eq!(panicked, by_panic, "{after:?}");
            assert!(by_panic || let_go, "the run's own note-off lets {home} go on LEFT: {after:?}");
            assert_eq!(job["result"]["content"]["restored"]["notes_released"], json!([{"panel": 1, "note": home}]), "{job:#}");
            assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
            s.engine().write(|st| st.limiter.speaker_saver = true);
        }
    }

    /// A policy that does not compile is refused with its reason, and the log keeps the same
    /// reason once, under the tool's name: here a character told to perform by a switch that holds
    /// no note on its panel, in run_policy, update_policy and replay_voice, and a factory name none
    /// of them has. Seen failing with each tool's log line taken out in turn (0 lines naming it
    /// where 1 was expected), and with a second line written in `policy_of` (2 lines where 1 was).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_policy_that_does_not_compile_is_refused_and_logged_with_its_reason() {
        let r = rig("refused-log", None);
        let s = &r.server;
        let mute = json!({"name": "mute",
            "rules": [{"id": "t", "input": "time_s", "map": {"kind": "linear", "from": [0, 1000], "to": [0.5, 0.5]}, "target": {"field": "cutoff", "panels": [3]}}],
            "switches": [{"id": "talk", "input": "voice_level_dbfs", "on_at": -30, "off_at": -40, "notes": {"panel": 2, "keys": [84]}}],
            "character": {"name": "chirp", "panel": 1, "when": {"switch": "talk", "on": true}}});
        let why = "character.when: switch \"talk\" holds no note on panel 1";
        let (lines, _guard) = crate::test_log::capture();
        let refused = |res: &CallToolResult, tail: &str| assert!(res.is_error == Some(true) && text(res).contains(why) && text(res).contains(tail), "{}", text(res));
        // The lines so far that give `why`, and the last of them.
        let logged = |why: &str| {
            let with = lines.with(&["WARN", why]);
            (with.len(), with.last().cloned().unwrap_or_default())
        };
        refused(&s.run_policy(run(json!({"policy": mute.clone(), "dry_run": true}))).await.unwrap(), "Nothing was started");
        let (n, last) = logged(why);
        assert!(n == 1 && last.contains("run_policy refused"), "{:?}", lines.all());
        let swap = Parameters(serde_json::from_value(json!({"job_id": "job-1", "policy": mute.clone()})).unwrap());
        refused(&s.update_policy(swap).await.unwrap(), "The running policy is unchanged");
        let (n, last) = logged(why);
        assert!(n == 2 && last.contains("update_policy refused") && last.contains("job=job-1"), "{:?}", lines.all());
        refused(&s.replay_voice(replay(json!({"file": "sing1", "policy": mute}))).await.unwrap(), "Nothing was started");
        let (n, last) = logged(why);
        assert!(n == 3 && last.contains("replay_voice refused") && last.contains("file=sing1"), "{:?}", lines.all());
        let res = s.run_policy(run(json!({"factory": "kazoo", "dry_run": true}))).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("no factory policy \"kazoo\"; the factory has talkbox, match, voice, sing, robot, chirp, chirp_voice, weird, vocoder"), "{}", text(&res));
        let (n, last) = logged("no factory policy \"kazoo\"");
        assert!(n == 1 && last.contains("run_policy refused"), "{:?}", lines.all());
        let res = s.replay_voice(replay(json!({"file": "sing1", "factory": "kazoo"}))).await.unwrap();
        assert!(res.is_error == Some(true) && text(&res).contains("is not one of"), "{}", text(&res));
        let (n, last) = logged("factory \"kazoo\" is not one of");
        assert!(n == 1 && last.contains("replay_voice refused"), "{:?}", lines.all());
        assert!(s.jobs().list().is_empty(), "nothing started");
    }

    /// The window's Stage switch: the run starts with no lease and no charge, agents' calls that
    /// play or take control are refused while it runs, and the switch moved stops it with its
    /// notes released and its fields back, the job reading as stopped with the switch's reason.
    /// Seen failing with the refusal off: the agent's run_policy was turned away only as "one job
    /// runs at a time"; with the stop flag unread: the run was still going 13.9 s later; and before
    /// the job knew a stop the window asked for: it read "failed".
    #[tokio::test(flavor = "multi_thread")]
    async fn the_window_switch_starts_and_stops_a_run_and_agents_wait() {
        let r = rig("voice-window", Some(vowel_fixture()));
        let s = &r.server;
        let before = start_patch(s);
        let window = s.new_session();
        let agent = s.new_session();
        let started = Instant::now();
        let id = window.start_window_policy(Policy::new(policy::voice_mode(0.0)).unwrap(), Duration::from_secs(60)).unwrap();
        running(s).await;
        assert!(s.engine().policy_status().unwrap().from_window);
        assert_eq!(s.budget().takes_used, 0, "the window's run is not charged");
        assert!(s.engine().control_status().lease.is_none(), "and takes no lease");
        let keys = json!({"name": "k", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.2, 0.6]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let refused = agent.run_policy(run(json!({"policy": keys, "duration_s": 5}))).await.unwrap();
        assert!(refused.is_error == Some(true) && text(&refused).contains("the window wins"), "{}", text(&refused));
        let refused = agent.admit(Use::Edit).unwrap_err();
        assert!(refused.contains("the window wins"), "{refused}");
        assert!(agent.window_run_refusal().is_some(), "acquire_control asks this first");
        r.fake.play_key(62, true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(notes_after(&r.fake, started).contains(&(0x91, 62, 64)), "mirrored on CENTER");
        assert!(window.stop_window_policy(&id, "the window's Stage switch moved to Talkbox"));
        let job = ended(s, &id).await;
        assert!(started.elapsed() < Duration::from_secs(5), "stopped by the switch, not at its length");
        assert_eq!(job["state"], "stopped", "a stop the person asked for is not a failure: {job:#}");
        assert_eq!(job["result"]["content"]["stopped"], "the policy stopped: the window's Stage switch moved to Talkbox", "{job:#}");
        flushed().await;
        assert!(notes_after(&r.fake, started).contains(&(0x81, 62, 0)), "released");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
        assert!(s.engine().policy_status().is_none());
        assert!(!window.stop_window_policy(&id, "again"), "already stopped");
        assert!(agent.admit(Use::Edit).is_ok(), "agents are let back in");
        r.fake.play_key(62, false);
    }

    /// Voice mode's consonant path at 192 kHz, the rate of the hardware takes, replayed offline
    /// through the live reader, `voice_inputs` and the runner, 10 ms tick by tick, on a synthetic
    /// "s" shaped like the first onset of take A (2026-12-11): the voice's 3 to 10 kHz band rose
    /// from about -60 to -27 dBFS over 50 to 60 ms. Here a hiss 33 dB under the "s" rises to it over
    /// 50 ms, linear in dB, so the voice's half level falls 25 ms into the rise. At four tick
    /// phases RIGHT stays at 0 before the rise, and its first volume CC, with the top of the
    /// measured pipeline added, goes out within 25 ms of the half level: 6.0 to 13.5 ms when
    /// written. The take's own 175 to 190 ms was the capture, not this path
    /// (reference/measured-response.md, "Voice mode on hardware (2026-12-11)"), so this passes on
    /// the code it was written against; seen failing with the consonant smoothing at 150 ms: the
    /// first CC came 46.0 ms after the half level.
    #[test]
    fn an_s_onset_at_192_khz_opens_right_within_25_ms_of_its_half_level() {
        use ps3300_audio::voice::synthetic;
        let sr = 192_000u32;
        let (lead, rise, hold, under_db) = (0.3f64, 0.05f64, 0.3f64, 33.0f64);
        let n = ((lead + 0.01 + rise + hold) * f64::from(sr)) as usize;
        let fade = sr as usize / 50;
        let hiss = synthetic::fricative(sr, (n + fade) as f32 / sr as f32 + 0.01, synthetic::S.0, synthetic::S.1, 1.0);
        let hiss = &hiss[fade..fade + n];
        let rms = (hiss.iter().map(|v| f64::from(v * v)).sum::<f64>() / n as f64).sqrt();
        let plateau = 10f64.powf(-27.0 / 20.0) / rms;
        let half = unit_to_cc(policy::HISS_VOLUME_MAX) / 2;
        for phase_ms in [0.0, 2.5, 5.0, 7.5] {
            let onset = lead + phase_ms / 1000.0;
            let x: Vec<f32> = hiss
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let t = i as f64 / f64::from(sr);
                    let db = -under_db * (1.0 - ((t - onset) / rise).clamp(0.0, 1.0));
                    (f64::from(v) * plateau * 10f64.powf(db / 20.0)) as f32
                })
                .collect();
            let policy = Policy::new(policy::voice_mode(0.0)).unwrap();
            let reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
            let mut runner = Runner::new(policy);
            let mut live = ps3300_core::hardware::HardwarePatch::default();
            let w = reader.window_len();
            let (mut right, mut trace) = (0u8, Vec::new());
            for k in 1.. {
                let t = k as f64 / TICK_HZ;
                let end = (t * f64::from(sr)) as usize;
                if end > x.len() {
                    break;
                }
                let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
                if end >= w {
                    let (f, bands) = reader.read_with_bands(&x[end - w..end], runner.policy().voice_bands());
                    voice_inputs(&f, bands, &mut inputs);
                }
                for wr in runner.tick(t, &inputs, &live) {
                    live.set(wr.target, wr.cc, wr.value);
                    if (wr.target, wr.cc) == (CcTarget::Mixer, mixer::CH_VOLUME[2]) {
                        right = wr.value;
                    }
                }
                trace.push((t, right));
            }
            let early: Vec<&(f64, u8)> = trace.iter().filter(|&&(t, v)| t < onset && v > 0).collect();
            assert!(early.is_empty(), "phase {phase_ms} ms: RIGHT opened before the rise: {early:?}");
            let first = trace.iter().find(|&&(_, v)| v > 0).map_or(f64::MAX, |&(t, _)| t);
            let lag = (first - (onset + rise / 2.0)) * 1000.0 + PIPELINE_TOP_MS;
            assert!(lag <= 25.0, "phase {phase_ms} ms: first CC {lag:.1} ms after the half level, pipeline included: {trace:?}");
            assert!(trace.iter().any(|&(_, v)| v >= half), "phase {phase_ms} ms: RIGHT never reached half open");
        }
    }

    /// Voice mode's duck, replayed offline through the live reader, `voice_inputs` and the runner
    /// at 10 ms ticks on a synthetic "ah, s, ah" shaped like an "s" spoken in a word: the "s" at
    /// -35 dBFS RMS carries noise at -40 dBFS RMS from 900 to 2900 Hz, about the 95th percentile
    /// of CENTER's band on the "s" frames of take paired_C2 (2026-12-11, -39.7 dBFS), over
    /// CENTER's -45 floor. The same input runs through voice mode with every duck taken out, as a
    /// reference. LEFT and CENTER reach 2 CC or under within 2 ticks of RIGHT's first CC and stay
    /// there while RIGHT is a quarter open or more; within 40 ms of the "s" ending they are back
    /// within 2 CC of the reference and stay there; before the "s" they equal it tick for tick.
    /// Seen failing with the duck's range moved 100 dB up, out of reach, which is today's voice
    /// mode: CENTER read 34, 36, 22 and 37 CC over the first four ticks RIGHT was open.
    #[test]
    fn an_s_ducks_left_and_center_and_the_vowel_comes_back_unchanged() {
        use ps3300_audio::voice::synthetic;
        let sr = 48_000u32;
        let at = |x: &[f32], dbfs: f32| {
            let rms = (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
            x.iter().map(|v| v * 10f32.powf(dbfs / 20.0) / rms).collect::<Vec<f32>>()
        };
        let (onset, s_len) = (0.4025f64, 0.3f64);
        let fade = sr as usize / 50;
        let n_s = (s_len * f64::from(sr)) as usize;
        let s = synthetic::fricative(sr, s_len as f32 + 0.04, synthetic::S.0, synthetic::S.1, 1.0);
        let leak = synthetic::fricative(sr, s_len as f32 + 0.04, 1900.0, 2000.0, 1.0);
        let s = at(&s[fade..fade + n_s], -35.0);
        // A later slice of the same seeded noise, so the two parts do not share their samples.
        let leak = at(&leak[2 * fade..2 * fade + n_s], -40.0);
        let mut x = at(&synthetic::vowel(sr, onset as f32, 48.0, &synthetic::AH), -28.0);
        x.extend(s.iter().zip(&leak).map(|(a, b)| a + b));
        x.extend(at(&synthetic::vowel(sr, 0.5, 48.0, &synthetic::AH), -28.0));
        let s_end = onset + s_len;
        let voice = policy::voice_mode(0.0);
        assert!(voice.rules.iter().any(|r| r.duck.is_some()), "voice mode ducks");
        let mut plain = voice.clone();
        for r in &mut plain.rules {
            r.duck = None;
        }
        // Per tick: time, LEFT, CENTER and RIGHT volume CCs.
        let replay = |spec: policy::PolicySpec| {
            let policy = Policy::new(spec).unwrap();
            let reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
            let mut runner = Runner::new(policy);
            let mut live = ps3300_core::hardware::HardwarePatch::default();
            let n = reader.window_len();
            let (mut vol, mut trace) = ([0u8; 3], Vec::new());
            for k in 1.. {
                let t = k as f64 / TICK_HZ;
                let end = (t * f64::from(sr)) as usize;
                if end > x.len() {
                    break;
                }
                let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
                if end >= n {
                    let (f, bands) = reader.read_with_bands(&x[end - n..end], runner.policy().voice_bands());
                    voice_inputs(&f, bands, &mut inputs);
                }
                for w in runner.tick(t, &inputs, &live) {
                    live.set(w.target, w.cc, w.value);
                    if let Some(p) = (0..3).find(|&p| (w.target, w.cc) == (CcTarget::Mixer, mixer::CH_VOLUME[p])) {
                        vol[p] = w.value;
                    }
                }
                trace.push((t, vol[0], vol[1], vol[2]));
            }
            trace
        };
        let (ducked, reference) = (replay(voice), replay(plain));
        let ah = reference.iter().filter(|r| r.0 < onset).map(|r| r.1.min(r.2)).max().unwrap();
        assert!(ah >= 40, "the vowel opens LEFT and CENTER before the \"s\": {reference:?}");
        let opened = ducked.iter().position(|r| r.0 >= onset && r.3 > 0).expect("RIGHT opens on the \"s\"");
        let quarter = unit_to_cc(policy::HISS_VOLUME_MAX) / 4;
        let held: Vec<_> = ducked[opened + 2..].iter().take_while(|r| r.0 < s_end).filter(|r| r.3 >= quarter && (r.1 > 2 || r.2 > 2)).collect();
        assert!(ducked[opened + 2].1 <= 2 && ducked[opened + 2].2 <= 2, "2 ticks after RIGHT opened: {:?}", &ducked[opened - 2..opened + 4]);
        assert!(held.is_empty(), "LEFT or CENTER open while RIGHT is a quarter open: {held:?}");
        let near = |a: &(f64, u8, u8, u8), b: &(f64, u8, u8, u8)| a.1.abs_diff(b.1) <= 2 && a.2.abs_diff(b.2) <= 2;
        let back = ducked.iter().zip(&reference).position(|(a, b)| a.0 >= s_end && near(a, b)).unwrap();
        let back_ms = (ducked[back].0 - s_end) * 1000.0;
        assert!(back_ms <= 40.0, "back {back_ms:.0} ms after the \"s\" ended: {:?} against {:?}", &ducked[back - 6..back + 1], &reference[back - 6..back + 1]);
        let after: Vec<_> = ducked.iter().zip(&reference).skip(back).filter(|(a, b)| !near(a, b)).collect();
        assert!(after.is_empty(), "the vowel after the \"s\" moved: {after:?}");
        let before: Vec<_> = ducked.iter().zip(&reference).filter(|(a, b)| a.0 < onset && (a.1, a.2) != (b.1, b.2)).collect();
        assert!(before.is_empty(), "the vowel before the \"s\" moved: {before:?}");
    }

    /// The sung notes' pitch floor sits a quarter tone over the live reader's pitch band floor,
    /// and their unvoiced share is the reader's own, so a pitch pegged at the band's edge or one
    /// the reader calls unvoiced never starts a note. Seen failing with the floor at 36.0.
    #[test]
    fn the_sung_gate_matches_the_live_reader() {
        let floor = 69.0 + 12.0 * (f64::from(ps3300_audio::voice::PITCH_BAND_HZ.0) / 440.0).log2() + 0.25;
        assert!((policy::SUNG_PITCH_FLOOR_MIDI - floor).abs() < 0.01, "floor {} against the band's {floor:.3}", policy::SUNG_PITCH_FLOOR_MIDI);
        assert_eq!(policy::SUNG_UNVOICED_SHARE, ps3300_audio::voice::UNVOICED_HF_SHARE);
    }

    /// Sing mode, replayed offline through the live reader, `voice_inputs` and the runner at 10
    /// ms ticks on a synthetic sung "ah" melody, each note with a 5 Hz vibrato that grows to
    /// +/-30 cents over its first 200 ms, as a singer's does:
    /// E3, then G3 sung 35 cents sharp and slid straight into A3 with no breath, then D3 sung 35
    /// cents flat. The two off-centre notes swing across the half-way point between two keys on
    /// every vibrato cycle. Each note plays its triad once (root an octave up on LEFT, the fifth
    /// on CENTER, the major third an octave over that on RIGHT), the slide puts the new chord on before the old one
    /// goes off, and the rests and the end leave nothing sounding.
    /// Seen failing with the move rule's hysteresis taken out (a move on the rounded pitch at any
    /// distance, at once): LEFT played 64, 67, 68, 67, 68, 67, 69, 62, 61, 62, 61, 62, 61, 62.
    #[test]
    fn a_sung_melody_with_vibrato_plays_one_triad_per_note() {
        use ps3300_audio::voice::synthetic;
        let sr = 48_000u32;
        // (sung pitch, MIDI; start s; length s). G3+35 runs straight into A3.
        let notes = [(52.0f32, 0.3f32, 0.6f32), (55.35, 1.15, 0.6), (57.0, 1.75, 0.6), (49.65, 2.6, 0.6)];
        let end = 3.5f32;
        // A singer's vibrato grows in after the onset; the full +/-30 cents from 200 ms.
        const VIBRATO_IN_S: f32 = 0.2;
        let midi_at = |t: f32| {
            notes.iter().find(|n| t >= n.1 && t < n.1 + n.2).map(|n| {
                let depth = 0.30 * ((t - n.1) / VIBRATO_IN_S).min(1.0);
                n.0 + depth * (2.0 * std::f32::consts::PI * 5.0 * (t - n.1)).sin()
            })
        };
        let raw = synthetic::voice(sr, end, midi_at, |_| 1.0, |_| synthetic::AH.to_vec(), None);
        let voiced: Vec<f32> = raw.iter().enumerate().filter(|(i, _)| midi_at(*i as f32 / sr as f32).is_some()).map(|(_, v)| *v).collect();
        let rms = (voiced.iter().map(|v| v * v).sum::<f32>() / voiced.len() as f32).sqrt();
        let x: Vec<f32> = raw.iter().map(|v| v * 10f32.powf(-28.0 / 20.0) / rms).collect();
        let policy = Policy::new(policy::sing_mode(0.0)).unwrap();
        let reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
        let mut runner = Runner::new(policy);
        let mut live = ps3300_core::hardware::HardwarePatch::default();
        let n = reader.window_len();
        // Per tick: time, the note events taken, and the notes sounding after them.
        type Tick = (f64, Vec<policy::NoteEvent>, Vec<(u8, u8)>);
        let mut trace: Vec<Tick> = Vec::new();
        for k in 1.. {
            let t = k as f64 / TICK_HZ;
            let at = (t * f64::from(sr)) as usize;
            if at > x.len() {
                break;
            }
            let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
            if at >= n {
                let (f, bands) = reader.read_with_bands(&x[at - n..at], runner.policy().voice_bands());
                voice_inputs(&f, bands, &mut inputs);
            }
            for w in runner.tick(t, &inputs, &live) {
                live.set(w.target, w.cc, w.value);
            }
            trace.push((t, runner.take_notes(), runner.sounding().to_vec()));
        }
        let ons = |panel: u8| -> Vec<u8> {
            trace.iter().flat_map(|r| &r.1).filter(|e| e.panel == panel && e.velocity > 0).map(|e| e.note).collect()
        };
        assert_eq!(ons(0), [64, 67, 69, 62], "LEFT plays each sung note an octave up, once");
        assert_eq!(ons(1), [71, 74, 76, 69], "CENTER plays the fifth");
        assert_eq!(ons(2), [80, 83, 85, 78], "RIGHT plays the major third an octave up");
        // Off within 210 ms of the voice stopping: the reader's 40 ms window, then the 150 ms
        // release, then two ticks.
        for (lo, hi) in [(1.11, 1.15), (2.56, 2.6), (3.41, 3.5)] {
            let held: Vec<_> = trace.iter().filter(|r| r.0 >= lo && r.0 < hi && !r.2.is_empty()).collect();
            assert!(held.is_empty(), "notes sound in the rest from {lo} to {hi} s: {:?}", held.first());
        }
        let slide = trace.iter().find(|r| r.1.iter().any(|e| e.panel == 0 && e.note == 69 && e.velocity > 0)).expect("A3 plays");
        let on = slide.1.iter().position(|e| e.panel == 0 && e.note == 69 && e.velocity > 0).unwrap();
        let off = slide.1.iter().position(|e| e.panel == 0 && e.note == 67 && e.velocity == 0).expect("G3 goes off as A3 comes on");
        assert!(on < off, "legato: the new chord's note-on before the old one's note-off: {:?}", slide.1);
        let late = (slide.0 - f64::from(notes[2].1)) * 1000.0;
        // 110 ms judged reading by reading; 120 once the median over the vibrato window has to
        // cross as well.
        assert!(late <= 130.0, "A3 came {late:.0} ms after the slide");
        let first = trace.iter().find(|r| !r.1.is_empty()).unwrap().0;
        let first_ms = (first - f64::from(notes[0].1)) * 1000.0;
        assert!(first_ms <= 80.0, "the first chord came {first_ms:.0} ms after the voice");
    }

    /// One tick of an offline replay.
    struct ReplayTick {
        t: f64,
        /// The note events the tick took.
        notes: Vec<policy::NoteEvent>,
        /// The notes sounding after them, as (panel 0-based, note).
        sounding: Vec<(u8, u8)>,
        /// The three mixer volumes as the run has left them, CC.
        vol: [u8; 3],
        /// LEFT's FINE as the run has left it, CC.
        fine: u8,
        /// LEFT's and CENTER's MG1 pitch depth as the run has left them, CC.
        vibrato: [u8; 2],
        /// RIGHT's RESONANCE INT as the run has left it, CC.
        breath: u8,
        /// The live reading, once the reader has a full window.
        frame: Option<LiveVoiceFrame>,
    }

    impl ReplayTick {
        /// The root sounding: LEFT's note.
        fn root(&self) -> Option<u8> {
            self.sounding.iter().find(|s| s.0 == 0).map(|s| s.1)
        }

        /// LEFT's note-ons this tick.
        fn root_ons(&self) -> impl Iterator<Item = u8> + '_ {
            self.notes.iter().filter(|e| e.panel == 0 && e.velocity > 0).map(|e| e.note)
        }
    }

    /// Replay `x` at `sr` through the live reader, `voice_inputs` and the runner at the run's own
    /// tick rate, as `run_blocking` does: each tick reads the newest `LiveVoice::window_len`
    /// samples ending at the tick's time. The run lasts the file and 1 s of silence after it, as
    /// replay_voice runs it.
    fn replay_offline(x: &[f32], sr: u32, spec: policy::PolicySpec) -> Vec<ReplayTick> {
        let policy = Policy::new(spec).unwrap();
        let mut reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
        let mut runner = Runner::new(policy);
        let mut live = ps3300_core::hardware::HardwarePatch::default();
        let n = reader.window_len();
        let mut padded = x.to_vec();
        padded.extend(std::iter::repeat_n(0.0, sr as usize));
        let mut trace = Vec::new();
        for k in 1.. {
            let t = k as f64 / TICK_HZ;
            let end = (t * f64::from(sr)) as usize;
            if end > padded.len() {
                break;
            }
            let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
            let mut frame = None;
            if end >= n {
                reader.set_trim_db(runner.trim_db());
                let (f, bands) = reader.read_with_bands(&padded[end - n..end], runner.policy().voice_bands());
                voice_inputs(&f, bands, &mut inputs);
                frame = Some(f);
            }
            for w in runner.tick(t, &inputs, &live) {
                live.set(w.target, w.cc, w.value);
            }
            let vol = std::array::from_fn(|p| live.get(CcTarget::Mixer, mixer::CH_VOLUME[p]));
            let fine = live.get(CcTarget::Panel(0), ps3300_core::cc::panel::SG_FINE);
            let vibrato = std::array::from_fn(|p| live.get(CcTarget::Panel(p as u8), ps3300_core::cc::panel::SG_MOD_MG1));
            let breath = live.get(CcTarget::Panel(2), ps3300_core::cc::panel::RESO_INT);
            trace.push(ReplayTick { t, notes: runner.take_notes(), sounding: runner.sounding().to_vec(), vol, fine, vibrato, breath, frame });
        }
        trace
    }

    /// sing1's held "ah" carries a +/-15 cent pitch wobble at 5.2 Hz (scripts/synth_voice_corpus.py),
    /// under every trained vibrato VocalSet's 20 singers sang (+/-49 cents at the 10th percentile of
    /// the men's clips): replayed through the live reader and sing mode at the window's +6 dB it
    /// reads as straight, and LEFT's and CENTER's MG1 depth reaches `SING_VIBRATO_STEPS`
    /// (CC 1 and 2) by 0.7 s into the note plus the 0.3 s window, and holds there to the note's last
    /// 0.3 s. Seen failing with `SUNG_STRAIGHT_CENTS` at 25: the depth never left rest.
    #[test]
    fn a_held_note_with_a_wobble_under_a_singers_vibrato_takes_on_the_chords_own() {
        let (x, sr) = corpus("sing1");
        let notes = reference_notes(&ps3300_audio::voice::analyze(&x, sr));
        let held = notes.iter().copied().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).unwrap();
        let trace = replay_offline(&x, sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let (a, b) = (tick_at(&trace, held.0 + 1.0), tick_at(&trace, held.1 - 0.3));
        assert!(b > a + 300, "the held note {held:?}");
        let off: Vec<(f64, [u8; 2])> = trace[a..b].iter().filter(|r| r.vibrato != policy::SING_VIBRATO_STEPS).map(|r| (r.t, r.vibrato)).collect();
        assert!(off.is_empty(), "the chord's own vibrato off on {} ticks of the held note, the first {:?}", off.len(), off.first());
    }

    /// Chord starts: the ticks that start notes with none sounding before them, by index.
    fn chord_starts(trace: &[ReplayTick]) -> Vec<usize> {
        (0..trace.len()).filter(|&i| trace[i].root_ons().next().is_some() && (i == 0 || trace[i - 1].sounding.is_empty())).collect()
    }

    /// Moves: the ticks that start notes while others sound, by index.
    fn moves(trace: &[ReplayTick]) -> Vec<usize> {
        (1..trace.len()).filter(|&i| trace[i].root_ons().next().is_some() && !trace[i - 1].sounding.is_empty()).collect()
    }

    /// Every note started was released: nothing sounds at the last tick, and each (panel, note)
    /// has as many note-offs as note-ons.
    fn all_released(trace: &[ReplayTick]) -> Result<(), String> {
        let last = trace.last().ok_or("no ticks")?;
        if !last.sounding.is_empty() {
            return Err(format!("still sounding at {:.2} s: {:?}", last.t, last.sounding));
        }
        let mut count: HashMap<(u8, u8), i64> = HashMap::new();
        for e in trace.iter().flat_map(|r| &r.notes) {
            *count.entry((e.panel, e.note)).or_default() += if e.velocity > 0 { 1 } else { -1 };
        }
        match count.into_iter().find(|&(_, c)| c != 0) {
            Some((k, c)) => Err(format!("{k:?} has {c} more note-ons than note-offs")),
            None => Ok(()),
        }
    }

    /// The tick index at or after `t_s`.
    fn tick_at(trace: &[ReplayTick], t_s: f64) -> usize {
        trace.iter().position(|r| r.t >= t_s - 1e-9).unwrap_or(trace.len())
    }

    /// How long a sung onset may read off its note before a held note is judged, s. On sing1 the
    /// live and the offline pitch both read about MIDI 48.7 over the first 30 ms of the "ah" at
    /// 18.74 s before settling on 45.5, and the chord moved 50 ms after it started (probe of
    /// 2026-12-11, this branch).
    const ONSET_SETTLE_S: f64 = 0.1;

    /// A reference note: start s, end s, median pitch MIDI.
    type RefNote = (f64, f64, f64);
    /// A phrase: start s, end s, its reference notes.
    type Phrase = (f64, f64, Vec<RefNote>);

    /// The offline tracker's (`voice::analyze`) notes at or over the sung notes' pitch floor.
    fn reference_notes(a: &ps3300_audio::voice::VoiceAnalysis) -> Vec<RefNote> {
        a.notes
            .iter()
            .filter(|n| f64::from(n.midi) >= policy::SUNG_PITCH_FLOOR_MIDI)
            .map(|n| (f64::from(n.start_s), f64::from(n.end_s), f64::from(n.midi)))
            .collect()
    }

    /// Reference notes joined into phrases where less than `PHRASE_GAP_S` separates them, as
    /// (start, end, the notes).
    fn phrases(notes: &[RefNote]) -> Vec<Phrase> {
        let mut out: Vec<Phrase> = Vec::new();
        for &n in notes {
            match out.last_mut() {
                Some(p) if n.0 - p.1 < PHRASE_GAP_S => {
                    p.1 = n.1;
                    p.2.push(n);
                }
                _ => out.push((n.0, n.1, vec![n])),
            }
        }
        out
    }

    /// Reference notes closer than this are one phrase, s: half the 1 s gap sing1b was sung with
    /// (corpus/voice/README.md).
    const PHRASE_GAP_S: f64 = 0.5;

    /// A take from corpus/voice.
    fn corpus(name: &str) -> (Vec<f32>, u32) {
        wav::read_mono(&corpus_dir().unwrap().join(format!("{name}.wav")), None).unwrap()
    }

    /// The voice reader and the match hold the envelope's points apart, one crate each: the same
    /// count over the same frequencies.
    #[test]
    fn the_reader_and_the_match_share_the_envelopes_points() {
        use ps3300_audio::voice;
        use ps3300_core::voice_match;
        assert_eq!(voice::ENVELOPE_POINTS, voice_match::ENVELOPE_POINTS);
        assert_eq!((f64::from(voice::ENVELOPE_HZ.0), f64::from(voice::ENVELOPE_HZ.1)), voice_match::ENVELOPE_HZ);
    }

    /// The columns `stage_row` writes for a Talkbox, Match or Voice tick, in order: the tick; the reading
    /// (NaN where absent); the switches; then the CCs as the run has left them, LEFT to RIGHT, the
    /// notes sounding on each panel and the CCs this tick sent.
    const STAGE_COLUMNS: &str = "k\tlevel\tpitch\tf1\tf2\tf3\thf\tunv\tcons\tburst\tcent\tair\tcpp\tb1\tb2\tsung\thiss\thead\tfry\
        \tv1\tv2\tv3\tl1\tl2\tl3\tc1\tc2\tc3\tr1\tr2\tr3\tcut1\tcut2\tcut3\tfine1\tfine2\tfine3\tint1\tint2\tint3\twave1\twave2\tam1\tn1\tn2\tn3\tcoarse1\tcoarse2\twarble1\tchirp\tsent";

    /// One Talkbox or Voice tick of `log_every_tick_of_each_take` (`STAGE_COLUMNS`).
    fn stage_row(k: usize, i: &PolicyInputs, runner: &Runner, live: &ps3300_core::hardware::HardwarePatch, sent: usize) -> String {
        use ps3300_core::cc::panel;
        let f = |v: Option<f32>| v.map_or("nan".to_string(), |v| format!("{v:.3}"));
        let mut row = vec![k.to_string()];
        row.extend([i.level_dbfs, i.pitch_midi, i.f1_hz, i.f2_hz, i.f3_hz, i.hf_share, i.unvoiced, i.consonant_dbfs, i.burst_dbfs, i.hf_centroid_hz, i.air_db, i.cpp_db].map(f));
        row.extend([0, 1].map(|b| f(i.band_dbfs.get(b).copied())));
        row.push(runner.sung_key().unwrap_or(-1).to_string());
        row.extend(["hiss", "head", "fry"].map(|id| u8::from(runner.switch_on(id) == Some(true)).to_string()));
        row.extend(mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc).to_string()));
        let get = |p: u8, cc: u8| live.get(CcTarget::Panel(p), cc).to_string();
        for p in 0..3 {
            row.extend([panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| get(p, cc)));
        }
        for cc in [panel::DLPF_CUTOFF, panel::SG_FINE, panel::RESO_INT] {
            row.extend([0, 1, 2].map(|p| get(p, cc)));
        }
        row.extend([get(0, panel::SG_WAVEFORM), get(1, panel::SG_WAVEFORM), get(0, panel::AMP_MOD_ON)]);
        row.extend([0u8, 1, 2].map(|p| runner.sounding().iter().filter(|n| n.0 == p).count().to_string()));
        row.extend([get(0, panel::SG_COARSE), get(1, panel::SG_COARSE), get(0, panel::SG_MOD_MG1), u8::from(runner.switch_on("chirp") == Some(true)).to_string()]);
        row.push(sent.to_string());
        row.join("\t")
    }

    /// The sung notes' part of a logged tick, tab separated, `nan` or -1 for none: the note the
    /// chord plays and the one the voice is on (MIDI as sung), ornament, chords started or moved so
    /// far, `voice_vibrato_cents`, `voice_straight_ms`, `voice_wobble_cents`, `voice_note_ms`,
    /// `voice_tempo_bpm`, the loud level, the brightness slope, the key found (0 to 11 major, 12 to
    /// 23 minor), the breath and cepstral peak readings, the CCs of FINE, volume and cutoff on
    /// LEFT, CENTER and RIGHT, LEFT's attack and release, and whether the tick counts as sung.
    fn sung_columns(runner: &Runner, t: f64, inputs: &PolicyInputs, live: &ps3300_core::hardware::HardwarePatch) -> String {
        use ps3300_core::{cc, hardware::CcTarget};
        let r = runner.sung_readings(t);
        let f = |x: Option<f64>| format!("{:.2}", x.unwrap_or(f64::NAN));
        let key = |k: Option<i32>| k.unwrap_or(-1).to_string();
        let found = r.key_found.map(|k| k.tonic as i32 + if k.scale == ps3300_core::settings::SingScale::Minor { 12 } else { 0 });
        let mut out = vec![key(r.key), key(r.line), u8::from(r.ornament).to_string(), r.notes.to_string()];
        out.extend([r.vibrato_cents, r.straight_ms, Some(r.wobble_cents), r.last_note_ms, r.tempo_bpm, Some(r.loud_level_dbfs), Some(r.bright_slope)].map(f));
        out.push(key(found));
        out.extend([inputs.air_db, inputs.cpp_db].map(|x| f(x.map(f64::from))));
        let panel = |p: u8, n: u8| live.get(CcTarget::Panel(p), n).to_string();
        out.extend((0..3).map(|p| panel(p, cc::panel::SG_FINE)));
        out.extend(cc::mixer::CH_VOLUME.map(|n| live.get(CcTarget::Mixer, n).to_string()));
        out.extend((0..3).map(|p| panel(p, cc::panel::DLPF_CUTOFF)));
        out.extend([panel(0, cc::panel::EM_ATTACK), panel(0, cc::panel::EM_RELEASE)]);
        out.push(u8::from(r.sung).to_string());
        out.join("\t")
    }

    /// A logger, not a check: replays each WAV named in the file `TAKES_LIST` (one path a line) as
    /// its own fresh Sing run from the studio prior, with no synth, and writes every tick, gaps
    /// included, to `TAKES_OUT/<line from 0>.tsv`: tick, level dBFS, pitch MIDI, hiss, head and fry
    /// on, LEFT's note (-1 for none), LEFT's vibrato depth CC, RIGHT's resonator intensity CC, the
    /// consonant level dBFS, `sung_columns`, and the two head voice readings those leave out: the
    /// spectral tilt and H1-A1. Run it with
    /// `TAKES_LIST=takes.txt TAKES_OUT=dir cargo test -p ps3300-mcp --lib --release -- --ignored log_every_tick_of_each_take`.
    ///
    /// `TAKES_MODE=talkbox` or `voice` runs that Stage mode instead, as the window does, its setup
    /// applied first and `TAKES_KEYS` (default `60,64,67`) held from the first tick, and writes a
    /// header line and `stage_row`'s columns. `TAKES_GAIN_DB` scales every take first, as another
    /// mic gain would, in any mode. Each run's `VoiceProfile` goes to `<line from 0>.voice.json`
    /// when it heard enough, and `TAKES_VOICES`, a file with one profile as JSON a line (blank for
    /// none), starts each run from a voice heard before, as the app starts one. `TAKES_FIXED` holds
    /// the input trim at 0, as before it was learned.
    ///
    /// `TAKES_MODE=custom TAKES_POLICY=recipe.json` reads a PolicySpec, with no keys unless
    /// TAKES_KEYS is set. The extra columns give the lowest sounding key per panel (-1 for
    /// none), and note starts and releases this tick. These are decisions before MIDI delivery.
    #[test]
    #[ignore = "a logger over recordings named in TAKES_LIST"]
    fn log_every_tick_of_each_take() {
        use std::io::Write as _;
        let files: Vec<String> = std::fs::read_to_string(std::env::var("TAKES_LIST").unwrap()).unwrap().lines().map(String::from).collect();
        let dir = PathBuf::from(std::env::var("TAKES_OUT").unwrap());
        let mode = std::env::var("TAKES_MODE").unwrap_or_else(|_| "sing".into());
        let custom = mode == "custom";
        let sing = mode == "sing";
        let spec = if custom {
            let path = std::env::var("TAKES_POLICY").expect("set TAKES_POLICY to a JSON policy file");
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
        } else if sing {
            policy::sing_mode(policy::STAGE_SENSITIVITY_DB)
        } else {
            policy::stage_mode(&mode, policy::STAGE_SENSITIVITY_DB, ps3300_core::settings::Singing::default()).expect("unknown TAKES_MODE")
        };
        let validated = Policy::new(spec).unwrap();
        let held: Vec<u8> = match (mode.as_str(), std::env::var("TAKES_KEYS")) {
            ("sing", _) => Vec::new(),
            (_, Ok(k)) => k.split(',').filter(|k| !k.is_empty()).map(|k| k.trim().parse().unwrap()).collect(),
            ("custom", _) => Vec::new(),
            _ => vec![60, 64, 67],
        };
        let gain = 10f32.powf(std::env::var("TAKES_GAIN_DB").map_or(0.0, |g| g.parse::<f32>().unwrap()) / 20.0);
        let voices: Vec<Option<policy::VoiceProfile>> = std::env::var("TAKES_VOICES").map_or(Vec::new(), |p| {
            let text = std::fs::read_to_string(p).unwrap();
            text.lines().map(|l| (!l.trim().is_empty()).then(|| serde_json::from_str(l).unwrap())).collect()
        });
        let fixed = std::env::var("TAKES_FIXED").is_ok();
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..6 {
                s.spawn(|| {
                    loop {
                        let c = next.fetch_add(1, Ordering::SeqCst);
                        let Some(path) = files.get(c) else { break };
                        let (mut x, sr) = wav::read_mono(Path::new(path), None).unwrap_or_else(|e| panic!("{path}: {e}"));
                        if gain != 1.0 {
                            x.iter_mut().for_each(|v| *v *= gain);
                        }
                        let policy = validated.clone();
                        let mut reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
                        let mut live = ps3300_core::hardware::HardwarePatch::default();
                        if let Some(setup) = policy.spec().setup.as_ref().filter(|_| !sing) {
                            live = ps3300_core::semantic::SemanticPatch::from_hardware(&live).applied(setup).to_hardware(Default::default());
                        }
                        let mut runner = Runner::new(policy);
                        if let Some(Some(voice)) = voices.get(c) {
                            runner.start_from_voice(voice);
                        }
                        runner.play_keys(&held);
                        let n = reader.window_len();
                        let mut out = std::io::BufWriter::new(std::fs::File::create(dir.join(format!("{c}.tsv"))).unwrap());
                        if custom {
                            writeln!(out, "{STAGE_COLUMNS}\tlow1\tlow2\tlow3\tstarts\treleases").unwrap();
                        } else if !sing {
                            writeln!(out, "{STAGE_COLUMNS}").unwrap();
                        }
                        for k in 1.. {
                            let t = k as f64 / TICK_HZ;
                            let end = (t * f64::from(sr)) as usize;
                            if end > x.len() {
                                break;
                            }
                            let mut inputs = PolicyInputs { time_s: t, keys: held.clone(), ..Default::default() };
                            if end >= n {
                                reader.set_trim_db(if fixed { 0.0 } else { runner.trim_db() });
                                let (f, bands) = reader.read_with_bands(&x[end - n..end], runner.policy().voice_bands());
                                voice_inputs(&f, bands, &mut inputs);
                            }
                            inputs.synth_in_mic = fixed;
                            let writes = runner.tick(t, &inputs, &live);
                            for w in &writes {
                                live.set(w.target, w.cc, w.value);
                            }
                            if !sing {
                                let row = stage_row(k, &inputs, &runner, &live, writes.len());
                                if custom {
                                    let [l, c, r] = [0, 1, 2].map(|p| runner.sounding().iter().filter(|n| n.0 == p).map(|n| i32::from(n.1)).min().unwrap_or(-1));
                                    let events = runner.take_notes();
                                    let starts = events.iter().filter(|e| e.velocity > 0).count();
                                    writeln!(out, "{row}\t{l}\t{c}\t{r}\t{starts}\t{}", events.len() - starts).unwrap();
                                } else {
                                    writeln!(out, "{row}").unwrap();
                                }
                                continue;
                            }
                            let on = |id: &str| u8::from(runner.switch_on(id) == Some(true));
                            let note = runner.sounding().iter().find(|n| n.0 == 0).map_or(-1, |n| i32::from(n.1));
                            let get = |p: u8, cc: u8| live.get(ps3300_core::hardware::CcTarget::Panel(p), cc);
                            writeln!(
                                out,
                                "{k}\t{}\t{}\t{}\t{}\t{}\t{note}\t{:?}\t{:?}\t{}\t{}\t{}\t{}",
                                inputs.level_dbfs.unwrap_or(-120.0),
                                inputs.pitch_midi.unwrap_or(f32::NAN),
                                on("hiss"),
                                on("head"),
                                on("fry"),
                                get(0, 36),
                                get(2, ps3300_core::cc::panel::RESO_INT),
                                inputs.consonant_dbfs.unwrap_or(-120.0),
                                sung_columns(&runner, t, &inputs, &live),
                                inputs.tilt_db.unwrap_or(f32::NAN),
                                inputs.h1_a1_db.unwrap_or(f32::NAN)
                            )
                            .unwrap();
                        }
                        if let Some(voice) = runner.voice_profile(None) {
                            std::fs::write(dir.join(format!("{c}.voice.json")), serde_json::to_string(&voice).unwrap()).unwrap();
                        }
                    }
                });
            }
        });
    }

    /// The root LEFT plays for a sung pitch, as sing mode keys it: rounded, transposed by
    /// `SING_TRANSPOSE`. Every sung pitch in the corpus folds to itself (48 to 80).
    fn sung_root(midi: f64) -> u8 {
        (midi.round() as i32 + i32::from(policy::SING_TRANSPOSE)) as u8
    }

    /// LEFT's note events as (tick in 10 ms, note, velocity), for comparing two replays.
    fn root_events(trace: &[ReplayTick]) -> Vec<(i64, u8, u8)> {
        trace.iter().flat_map(|r| r.notes.iter().filter(|e| e.panel == 0).map(move |e| ((r.t * TICK_HZ).round() as i64, e.note, e.velocity))).collect()
    }

    /// Breath through the live reader and sing mode at +6 dB, read against the singer's own: a
    /// synthetic "ah" on A3 sung plainly for 6 s, then with broadband breath noise under it for
    /// 2 s, all through a mic dark above 1.5 kHz (two one-pole low-passes), where the breathy
    /// "ah"'s breath reading stays under 0 dB. Once the warm-up is over, RIGHT's RESONANCE INT
    /// stays where the setup puts it through the plain "ah", and from 0.5 s into the breathy part
    /// to its end holds past half way down. Seen failing with the rule on `VoiceAirDb` from 0 to
    /// 6 dB, as before: RIGHT's INT stayed at rest on the breathy part.
    #[test]
    fn breath_in_the_voice_flattens_rights_vowel_and_plain_singing_does_not() {
        use ps3300_audio::voice::synthetic;
        let (rest, flat) = (unit_to_cc(policy::SING_AIR_RESO[0]), unit_to_cc(policy::SING_AIR_RESO[1]));
        let half = unit_to_cc((policy::SING_AIR_RESO[0] + policy::SING_AIR_RESO[1]) / 2.0);
        let sr = 48_000;
        let dark = |x: &[f32]| {
            let a = (-2.0 * std::f32::consts::PI * 1500.0 / sr as f32).exp();
            let mut y = x.to_vec();
            for _ in 0..2 {
                let mut s = 0.0f32;
                for v in y.iter_mut() {
                    s = (1.0 - a) * *v + a * s;
                    *v = s;
                }
            }
            y
        };
        let ah = synthetic::vowel(sr, 8.0, 57.0, &synthetic::AH);
        let noise = synthetic::fricative(sr, 2.0, 2000.0, 4000.0, 0.1);
        let mut x = ah.clone();
        for (v, n) in x[6 * sr as usize..].iter_mut().zip(&noise) {
            *v += n;
        }
        let trace = replay_offline(&dark(&x), sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let air: Vec<f32> = trace.iter().filter(|r| r.t > 6.5 && r.t < 8.0).filter_map(|r| r.frame.and_then(|f| f.air_db)).collect();
        assert!(air.len() > 100 && air.iter().all(|&a| a < 0.0), "the breathy part's breath reading: {:?}", air.iter().copied().reduce(f32::max));
        let sounding = |from: f64, to: f64| trace.iter().filter(|r| r.root().is_some() && r.t >= from && r.t < to).map(|r| r.breath).collect::<Vec<u8>>();
        let (plain, breathy) = (sounding(2.5, 6.0), sounding(6.5, 8.0));
        assert!(plain.len() > 300 && breathy.len() > 100, "{} plain and {} breathy ticks sounding", plain.len(), breathy.len());
        assert!(plain.iter().all(|&v| v == rest), "plain: RIGHT's INT {:?}, not {rest}", plain.iter().find(|&&v| v != rest));
        assert!(breathy.iter().all(|v| (flat..=half).contains(v)), "breathy: RIGHT's INT {:?} outside {flat}..={half}", breathy.iter().find(|v| !(flat..=half).contains(v)));
    }

    /// sing1 (corpus/voice, one held "ah" near A#2) replayed through the live reader and sing
    /// mode at the window's +6 dB, tick by tick at the run's 100 Hz. The offline tracker
    /// (`voice::analyze`) finds the held "ah" as the take's one note over 5 s, so the root is A#2
    /// keyed an octave up, 58. Over that note one chord starts, and from `ONSET_SETTLE_S` after its
    /// start to its end the root is 58 every tick with no move. Every other chord start lies where
    /// the offline tracker also finds a voice, and every note is released by the end.
    /// The corpus takes are synthetic since 2026-12-13 (scripts/synth_voice_corpus.py); the
    /// failures quoted in these tests' notes were seen on the recorded takes they replaced.
    /// Seen failing with sing mode's move threshold at 50 cents (its floor) instead of 70: the root
    /// left 58 for 57 or 59 on 49 ticks of the held note, the first at 18.90 s.
    #[test]
    fn sing1_replayed_holds_one_chord_on_the_sung_root() {
        let (x, sr) = corpus("sing1");
        let notes = reference_notes(&ps3300_audio::voice::analyze(&x, sr));
        let held = notes.iter().copied().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).unwrap();
        assert!(held.1 - held.0 > 5.0, "the held \"ah\" is the take's one long note: {notes:?}");
        let root = sung_root(held.2);
        assert_eq!(root % 12, 10, "sung near A#2: {held:?}");
        let trace = replay_offline(&x, sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let starts = chord_starts(&trace);
        let ph = phrases(&notes);
        for &i in &starts {
            assert!(ph.iter().any(|p| trace[i].t >= p.0 - 0.1 && trace[i].t <= p.1 + 0.1), "a chord at {:.2} s with no voice: {ph:?}", trace[i].t);
        }
        let in_held: Vec<f64> = starts.iter().map(|&i| trace[i].t).filter(|&t| t >= held.0 - 0.1 && t <= held.1).collect();
        assert_eq!(in_held.len(), 1, "chords started over the held note {held:?}: {in_held:?}");
        let (a, b) = (tick_at(&trace, held.0 + ONSET_SETTLE_S), tick_at(&trace, held.1));
        let off: Vec<(f64, Option<u8>)> = trace[a..b].iter().filter(|r| r.root() != Some(root)).map(|r| (r.t, r.root())).collect();
        assert!(off.is_empty(), "the root left {root} while held: {off:?}");
        let moved: Vec<f64> = moves(&trace).into_iter().filter(|&i| (a..b).contains(&i)).map(|i| trace[i].t).collect();
        assert!(moved.is_empty(), "moves while held: {moved:?}");
        all_released(&trace).unwrap();
    }

    /// sing1b (three sung notes, A#2, G#2 drifting up to A#2, A#2 with a slide up to C3, a 1 s
    /// gap between notes) replayed through the live reader and sing mode at +6 dB. The offline
    /// tracker's notes, joined where under `PHRASE_GAP_S` apart, give three phrases. Exactly one
    /// chord starts in each, and in each gap a tick sounds nothing. From `ONSET_SETTLE_S` into a
    /// phrase, on every tick where the offline tracker reads a pitch and a chord sounds (732), the
    /// root keyed an octave down stands within a semitone of the pitch read that tick or up to
    /// `TRACK_LAG_TICKS` before it; against the same tick alone 688 of the 732 did, the rest
    /// inside a move's wait. The
    /// third phrase holds an offline note that rounds to a C, and a move puts the root on that C
    /// keyed an octave up (60) while it lasts. Every note is released by the end.
    /// Seen failing with the sung notes' release switched off (a key never let go on silence):
    /// one chord start, at 14.36 s, for the three phrases. With the release at its 1000 ms
    /// ceiling instead it passed: the 1.03 s gap is longer.
    #[test]
    fn sing1b_replayed_starts_three_chords_whose_roots_track_the_voice() {
        let (x, sr) = corpus("sing1b");
        let analysis = ps3300_audio::voice::analyze(&x, sr);
        let notes = reference_notes(&analysis);
        let ph = phrases(&notes);
        assert_eq!(ph.len(), 3, "three sung notes: {ph:?}");
        let trace = replay_offline(&x, sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let starts: Vec<f64> = chord_starts(&trace).into_iter().map(|i| trace[i].t).collect();
        assert_eq!(starts.len(), 3, "chord starts {starts:?} for phrases {ph:?}");
        for (t, p) in starts.iter().zip(&ph) {
            assert!(*t >= p.0 - 0.1 && *t <= p.1, "the chord at {t:.2} s lies outside its phrase {:.2} to {:.2}", p.0, p.1);
        }
        for w in ph.windows(2) {
            let (a, b) = (tick_at(&trace, w[0].1), tick_at(&trace, w[1].0));
            assert!(trace[a..b].iter().any(|r| r.sounding.is_empty()), "the gap from {:.2} to {:.2} s never sounds nothing", w[0].1, w[1].0);
        }
        let lag_ms = f64::from(policy::SING_CHANGE_MS + LiveVoice::new(sr, policy::SM7DB_GATE_DBFS).centre_lag_ms().1);
        assert!(lag_ms <= TRACK_LAG_TICKS as f64 * 1000.0 / TICK_HZ && lag_ms > (TRACK_LAG_TICKS - 1) as f64 * 1000.0 / TICK_HZ, "{lag_ms} ms");
        // The offline tracker's pitch by 10 ms frame.
        let by_frame: HashMap<i64, f64> =
            analysis.frames.iter().filter_map(|f| f.midi.map(|m| ((f64::from(f.t_s) * TICK_HZ).round() as i64, f64::from(m)))).collect();
        let (mut judged, mut near) = (0usize, 0usize);
        let mut far = Vec::new();
        for p in &ph {
            for r in &trace[tick_at(&trace, p.0 + ONSET_SETTLE_S)..tick_at(&trace, p.1)] {
                let k = (r.t * TICK_HZ).round() as i64;
                let (Some(root), Some(&m)) = (r.root(), by_frame.get(&k)) else { continue };
                judged += 1;
                let sung = f64::from(root) - f64::from(policy::SING_TRANSPOSE);
                // The pitch this tick, or one the move time and the reader's lag ago.
                if (k - TRACK_LAG_TICKS..=k).any(|j| by_frame.get(&j).is_some_and(|p| (sung - p).abs() <= 1.0)) {
                    near += 1;
                } else {
                    far.push((r.t, root, m));
                }
            }
        }
        assert!(judged > 500 && far.is_empty(), "{near} of {judged} ticks within a semitone; off: {far:?}");
        let c = ph[2].2.iter().copied().find(|n| sung_root(n.2).is_multiple_of(12)).expect("the slide reaches a C");
        let to_c: Vec<f64> = moves(&trace).into_iter().filter(|&i| trace[i].root_ons().any(|n| n == sung_root(c.2))).map(|i| trace[i].t).collect();
        assert!(to_c.iter().any(|&t| t >= c.0 - 0.1 && t <= c.1), "a move to {} while the C sounds {c:?}: moves to it at {to_c:?}", sung_root(c.2));
        all_released(&trace).unwrap();
    }

    /// How far back the root may follow the offline pitch, ticks: sing mode's 80 ms move time
    /// (`SING_CHANGE_MS`) plus the live pitch window's centre lag at 48 kHz
    /// (`LiveVoice::centre_lag_ms`), rounded up to whole ticks; the test checks the sum fits.
    const TRACK_LAG_TICKS: i64 = 10;

    /// Ticks the live reader may read voiced inside one "s" and still count it as one, 50 ms.
    const S_GAP_TICKS: usize = 5;

    /// The longest run of ticks the live reader calls unvoiced, allowing `S_GAP_TICKS` between
    /// them, as (first, last) tick index.
    fn longest_unvoiced(trace: &[ReplayTick]) -> (usize, usize) {
        let (mut best, mut cur): ((usize, usize), Option<(usize, usize)>) = ((0, 0), None);
        for (i, r) in trace.iter().enumerate() {
            if !r.frame.is_some_and(|f| f.unvoiced) {
                continue;
            }
            cur = match cur {
                Some((a, b)) if i - b <= S_GAP_TICKS + 1 => Some((a, i)),
                _ => Some((i, i)),
            };
            let c = cur.unwrap();
            if c.1 - c.0 > best.1 - best.0 {
                best = c;
            }
        }
        best
    }

    /// sing2 (a wide swoop, "sss" for about 3 s, then "ah" near B2) replayed through the live
    /// reader and sing mode at +6 dB. The "sss" is found from the take: the longest run of ticks
    /// the live reader calls unvoiced, gaps of up to 50 ms inside it allowed, over 2 s long. No
    /// note of the chord starts in it, only the hiss sounds from 100 ms into it to its end, and every note started
    /// is released by the end. On this take the "sss" runs from 10.9 s for 3.2 s.
    /// The live reader finds no pitch in it, so the sung gate's unvoiced share alone is not what
    /// holds it: with the share at 1.01 the test still passed. Seen failing with both checks taken
    /// out (the share at 1.01 and a pitch of MIDI 60 put on every reading over the gate): a note
    /// (LEFT 72) started at 11.04 s.
    #[test]
    fn sing2_replayed_starts_no_note_on_the_s() {
        let (x, sr) = corpus("sing2");
        let trace = replay_offline(&x, sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let (a, b) = longest_unvoiced(&trace);
        let (from, to) = (trace[a].t, trace[b].t);
        assert!(to - from > 2.0, "the \"sss\" runs {from:.2} to {to:.2} s");
        let started: Vec<(f64, Vec<u8>)> =
            trace[a..=b].iter().filter(|r| r.root_ons().next().is_some()).map(|r| (r.t, r.root_ons().collect())).collect();
        assert!(started.is_empty(), "notes started in the \"sss\" from {from:.2} to {to:.2} s: {started:?}");
        let hiss: Vec<(u8, u8)> = policy::SING_HISS_KEYS.map(|k| (2, k)).collect();
        let other: Vec<f64> = trace[tick_at(&trace, from + 0.1)..=b].iter().filter(|r| r.sounding != hiss).map(|r| r.t).collect();
        assert!(other.is_empty(), "something other than the hiss sounds in the \"sss\": {other:?}");
        all_released(&trace).unwrap();
    }

    /// paired_A ("ah" near C3 then "sss", seven times) in sing mode: every tick the live reader
    /// calls unvoiced has the twelve hiss keys on RIGHT, but for the first and last of each run, with
    /// its volume open and LEFT's and CENTER's at 0 (on one last tick the voice is already coming
    /// back); no tick with a pitch has them; and each "ah" still starts one chord. Seen failing with
    /// the hiss switch's on_at 90 dB out of reach: all 673 "s" ticks missed.
    #[test]
    fn paired_a_in_sing_hisses_on_every_s_and_on_no_vowel() {
        let (x, sr) = corpus("paired_A");
        let trace = replay_offline(&x, sr, policy::sing_mode(policy::STAGE_SENSITIVITY_DB));
        let keys: Vec<u8> = policy::SING_HISS_KEYS.collect();
        let hiss = |r: &ReplayTick| keys.iter().all(|&k| r.sounding.contains(&(2, k)));
        let unvoiced = |i: usize| trace[i].frame.is_some_and(|f| f.unvoiced);
        let s: Vec<&ReplayTick> = (1..trace.len() - 1).filter(|&i| (i - 1..=i + 1).all(unvoiced)).map(|i| &trace[i]).collect();
        let missed: Vec<(f64, [u8; 3])> = s.iter().filter(|r| !(hiss(r) && r.vol[0] == 0 && r.vol[1] == 0 && r.vol[2] > 0)).map(|r| (r.t, r.vol)).collect();
        assert!(s.len() > 300 && missed.is_empty(), "{} of {} \"s\" ticks: {:?}", missed.len(), s.len(), &missed[..missed.len().min(20)]);
        let ah: Vec<&ReplayTick> = trace.iter().filter(|r| r.frame.is_some_and(|f| f.midi.is_some() && !f.unvoiced)).collect();
        let on_ah: Vec<f64> = ah.iter().filter(|r| hiss(r)).map(|r| r.t).collect();
        assert!(ah.len() > 300 && on_ah.is_empty(), "a hiss on the \"ah\" at {on_ah:?}");
        assert_eq!(chord_starts(&trace).len(), 7);
        all_released(&trace).unwrap();
    }

    /// sing1b in sing mode: LEFT, its bend included, sounds closer to the live pitch than the bare
    /// key does. Seen failing with the bend rules left out.
    #[test]
    fn the_bend_brings_the_chord_to_the_sung_pitch() {
        let (x, sr) = corpus("sing1b");
        let spec = policy::sing_mode(policy::STAGE_SENSITIVITY_DB);
        // (bent, bare) cents from the live pitch, on every tick that has both a pitch and a root.
        let mut d: Vec<(f64, f64)> = Vec::new();
        for r in &replay_offline(&x, sr, spec) {
            let (Some(root), Some(m)) = (r.root(), r.frame.and_then(|f| f.midi)) else { continue };
            let bare = (f64::from(root) - f64::from(policy::SING_TRANSPOSE) - f64::from(m)) * 100.0;
            d.push((bare + (f64::from(r.fine) - 64.0) * 100.0 / 64.0, bare));
        }
        let mid = |f: fn(&(f64, f64)) -> f64| {
            let mut v: Vec<f64> = d.iter().map(|x| f(x).abs()).collect();
            v.sort_by(f64::total_cmp);
            v[v.len() / 2]
        };
        let (bent, bare) = (mid(|x| x.0), mid(|x| x.1));
        assert!(d.len() > 300 && bent < 5.0 && bare > 2.0 * bent, "{} ticks, {bent:.1} cents off with the bend, {bare:.1} without", d.len());
    }

    /// paired_A (Voice mode take A: "sss" against "ah" on a held C3) replayed through the live
    /// reader and voice mode at +6 dB. On every tick the live reader calls unvoiced (554), from the
    /// second tick of each unvoiced run on (the duck's 5 ms attack starts on the first), LEFT's and
    /// CENTER's volumes stand at CC 0 and RIGHT's hiss is open; on the voiced "ah" ticks LEFT and
    /// CENTER are open at the median and RIGHT shut.
    /// Seen failing with voice mode's duck taken out of LEFT's and CENTER's rules: CENTER at 15,
    /// 24, 16 and 9 CC on 4 of the 554 "s" ticks (7.85 to 7.88 s).
    #[test]
    fn paired_a_replayed_ducks_left_and_center_on_every_s_tick() {
        let (x, sr) = corpus("paired_A");
        let trace = replay_offline(&x, sr, policy::voice_mode(policy::STAGE_SENSITIVITY_DB));
        let unvoiced = |i: usize| trace[i].frame.is_some_and(|f| f.unvoiced);
        let s_ticks: Vec<usize> = (1..trace.len()).filter(|&i| unvoiced(i) && unvoiced(i - 1)).collect();
        assert!(s_ticks.len() > 300, "{} unvoiced ticks", s_ticks.len());
        let open: Vec<(f64, [u8; 3])> = s_ticks.iter().map(|&i| &trace[i]).filter(|r| r.vol[0] > 0 || r.vol[1] > 0).map(|r| (r.t, r.vol)).collect();
        assert!(open.is_empty(), "LEFT or CENTER open on {} of {} \"s\" ticks: {:?}", open.len(), s_ticks.len(), &open[..open.len().min(20)]);
        let hiss = s_ticks.iter().filter(|&&i| trace[i].vol[2] > 0).count();
        assert!(hiss as f64 >= 0.95 * s_ticks.len() as f64, "RIGHT open on {hiss} of {} \"s\" ticks", s_ticks.len());
        let ah: Vec<&ReplayTick> = trace.iter().filter(|r| r.frame.is_some_and(|f| f.midi.is_some() && !f.unvoiced)).collect();
        let median = |p: usize| {
            let mut v: Vec<u8> = ah.iter().map(|r| r.vol[p]).collect();
            v.sort_unstable();
            v[v.len() / 2]
        };
        assert!(ah.len() > 300 && median(0) > 20 && median(1) > 20 && median(2) == 0, "{} \"ah\" ticks, medians {} {} {}", ah.len(), median(0), median(1), median(2));
    }

    /// paired_A ("ah" near C3 for 1.2 s then "sss" for 1 s, seven times from 6 s) through the live
    /// reader and chirp_voice at the window's +6 dB, with no synth. The voice starts LEFT's key,
    /// Chirp's home key 90, at 6.04 s, with the first "ah". The level dips at each turn from
    /// "ah" to "sss" and back for less than the switch's release, so the key stays down through
    /// all seven pairs, one phrase, and is let go once, at 22.26 s, 0.28 s after the last "s"
    /// tick. LEFT's volume takes 50 values over the take, which is the character performing, and
    /// ends at 0. Of the 812 ticks the reader calls a voiced "ah", 811 have the key down; all
    /// 673 "s" ticks chirp on RIGHT with LEFT's key down too, the "s" being loud enough to
    /// count as the voice. No note plays on CENTER and nothing writes its volume.
    /// Figures from this run. Seen failing twice: with the runner's stand-in for the
    /// switch's key taken out ("LEFT's volume took 1 values"), and with the switch's key stopped as its value falls ("LEFT's key
    /// goes down once and up once", 28 note events where 2 were expected).
    #[test]
    fn paired_a_in_chirp_voice_talks_through_each_ah_and_chirps_on_each_s() {
        let (x, sr) = corpus("paired_A");
        let trace = replay_offline(&x, sr, policy::chirp_voice(policy::STAGE_SENSITIVITY_DB));
        let events = |panel: u8, note: u8| -> Vec<(f64, bool)> { trace.iter().flat_map(|r| r.notes.iter().filter(move |e| (e.panel, e.note) == (panel, note)).map(move |e| (r.t, e.velocity > 0))).collect() };
        let home = ps3300_core::character::chirp().home_key();
        let (talk, chirp) = (events(0, home), events(2, 88));
        assert_eq!(talk.iter().map(|e| e.1).collect::<Vec<_>>(), [true, false], "LEFT's key goes down once and up once: {talk:?}");
        assert!((6.0..=6.1).contains(&talk[0].0), "the key starts with the first \"ah\": {talk:?}");
        assert_eq!(chirp.iter().filter(|e| e.1).count(), 7, "one chirp for each \"sss\": {chirp:?}");
        let ah: Vec<&ReplayTick> = trace.iter().filter(|r| r.frame.is_some_and(|f| f.midi.is_some() && !f.unvoiced)).collect();
        let unvoiced = |i: usize| trace[i].frame.is_some_and(|f| f.unvoiced);
        let s: Vec<&ReplayTick> = (1..trace.len() - 1).filter(|&i| (i - 1..=i + 1).all(unvoiced)).map(|i| &trace[i]).collect();
        let held = |r: &&&ReplayTick| r.sounding.contains(&(0, home));
        let (with_key, s_with_key) = (ah.iter().filter(held).count(), s.iter().filter(held).count());
        assert!(ah.len() > 300 && with_key as f64 >= 0.98 * ah.len() as f64, "LEFT's key is down on {with_key} of {} \"ah\" ticks", ah.len());
        let chirping = s.iter().filter(|r| r.sounding.contains(&(2, 88)) && r.vol[2] > 0).count();
        assert!(s.len() > 300 && chirping == s.len() && s_with_key == s.len(), "RIGHT chirps on {chirping} of {} \"s\" ticks, LEFT's key down on {s_with_key}", s.len());
        let after = talk[1].0 - s.last().map_or(0.0, |r| r.t);
        assert!((0.2..=0.35).contains(&after), "the key is let go {after:.2} s after the last \"s\" tick, at {:.2} s", talk[1].0);
        let volumes = |p: usize| trace.iter().map(|r| r.vol[p]).collect::<std::collections::BTreeSet<u8>>();
        assert!(volumes(0).len() > 20, "LEFT's volume took {} values", volumes(0).len());
        assert_eq!(trace.last().map(|r| r.vol[0]), Some(0), "the run ended and closed LEFT");
        assert!(volumes(1).len() == 1 && trace.iter().all(|r| r.notes.iter().all(|e| e.panel != 1)), "CENTER rests: {:?}", volumes(1));
        all_released(&trace).unwrap();
        // The figures the comment above states.
        let hundredths = |s: f64| (s * 100.0).round() as u32;
        assert_eq!((hundredths(talk[0].0), hundredths(talk[1].0), hundredths(after), ah.len(), with_key, s.len(), volumes(0).len()), (604, 2226, 28, 812, 811, 673, 50));
    }

    /// The hub's mic runs at 192 kHz on hardware and the corpus at 48 kHz. sing1b replayed at
    /// its own 48 kHz and resampled to 192 kHz (`voice::resample`) through the live reader and
    /// sing mode gives the same note events tick for tick, so replay_voice feeds a file at its
    /// own rate. The upsampled take holds nothing over 24 kHz, as the corpus does not (it was
    /// low-passed at 20 kHz), so this says nothing of content above that.
    /// Seen failing with the live reader's pitch tracker built at 48 kHz whatever the input's
    /// rate: the 192 kHz replay sent no note event at all, against 48 at 48 kHz.
    #[test]
    fn sing1b_reads_the_same_at_48_and_192_khz() {
        let (x, sr) = corpus("sing1b");
        let hi = ps3300_audio::voice::resample(&x, sr, 192_000);
        let spec = || policy::sing_mode(policy::STAGE_SENSITIVITY_DB);
        let (a, b) = (root_events(&replay_offline(&x, sr, spec())), root_events(&replay_offline(&hi, 192_000, spec())));
        assert!(a.len() > 10, "{a:?}");
        assert_eq!(a, b, "48 kHz against 192 kHz");
    }

    /// Edits (insert, delete, change) that turn `a` into `b`.
    fn edit_distance(a: &[u8], b: &[u8]) -> usize {
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut prev = row[0];
            row[0] = i + 1;
            for (j, y) in b.iter().enumerate() {
                let here = row[j + 1];
                row[j + 1] = (prev + usize::from(x != y)).min(row[j] + 1).min(here + 1);
                prev = here;
            }
        }
        row[b.len()]
    }

    /// Tick phases the offline prediction is made at, ms: where a 10 ms tick falls against the
    /// take moves which tick first sees a pitch held or moved. On sing1b, phases of 0, 1, 2, 3,
    /// 5, 7 and 9 ms all started 3 chords and made 19 to 22 moves (probe of 2026-12-11, this
    /// branch), so a real-time run, whose ticks fall at any phase and jitter, is held to the
    /// nearest of these.
    const PREDICT_PHASES_MS: [f64; 4] = [0.0, 2.5, 5.0, 7.5];

    /// LEFT's note-ons, chord starts and moves of `x` replayed offline with `ms` of silence
    /// before it.
    fn predicted(x: &[f32], sr: u32, ms: f64, spec: policy::PolicySpec) -> (Vec<u8>, usize, usize) {
        let mut y = vec![0.0f32; (ms / 1000.0 * f64::from(sr)).round() as usize];
        y.extend_from_slice(x);
        let t = replay_offline(&y, sr, spec);
        (t.iter().flat_map(|r| r.root_ons().collect::<Vec<_>>()).collect(), chord_starts(&t).len(), moves(&t).len())
    }

    fn replay(v: Value) -> Parameters<ReplayVoiceParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    /// Only for signals generated by these tests. An unmarked take in recordings is private.
    fn write_replay_fixture(path: &Path, samples: &[f32], rate: u32) {
        wav::write_recording(path, samples, rate, &Recording::local(Source::Replay)).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn direct_replay_refuses_an_unclassified_recording_before_swapping_the_mic() {
        let r = rig("unclassified-replay", Some(vowel_fixture()));
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("unknown.wav");
        wav::write_mono(&path, &[0.25; 3200], 16_000).unwrap();
        assert_eq!(wav::file_source(&path), Source::Unclassified);
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir), vec![]).require_extension("wav"));
        let mic = s.hub().input(Role::Mic).unwrap();
        let result = s.replay_voice(replay(json!({"file":"unknown.wav", "factory":"sing"}))).await.unwrap();
        assert!(result.is_error == Some(true) && text(&result).contains("needs microphone permission"), "{}", text(&result));
        assert!(s.jobs().list().is_empty() && s.budget().takes_used == 0);
        assert!(mic_is(&s, &mic));
    }

    fn grid_replay(name: &str) -> Parameters<ReplayVoiceParams> {
        let mut spec: Value = serde_json::from_str(include_str!("../../../scripts/measure/probes/quick-speech.json")).unwrap();
        spec["name"] = json!(name);
        replay(json!({"file":"sing1", "policy":spec, "pitch_grid":true}))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn center_entry_rejects_unrelated_policies_before_admission() {
        let r = rig("center-entry-refusal", Some(vowel_fixture()));
        for mode in ["control", "aligned", "early"] {
            let p = replay(json!({"file":"sing1", "pitch_grid":true, "center_entry":mode,
                "note_trace_ms":0, "policy":serde_json::from_str::<Value>(
                    include_str!("../../../scripts/measure/probes/quick-speech.json")).unwrap()}));
            let result = r.server.replay_voice(p).await.unwrap();
            assert!(result.is_error == Some(true) && text(&result).contains("center_entry"), "{result:?}");
            assert!(r.server.jobs().list().is_empty() && r.server.budget().takes_used == 0);
        }
    }

    #[test]
    fn center_deadline_advance_preserves_worker_and_reservation() {
        let us = Duration::from_micros;
        let decided = Instant::now();
        let due = decided + us(9981);
        let began = due + us(4001);
        let after = began + us(1648);
        let mut p = Pace::new(due, us(1645));
        p.lead_floor = us(5000);
        p.aligned_lead = Some(p.lead_floor);
        let prior = p.aligned_lead;
        let grid = due + p.lead_floor;
        let mut st = p.step(Some(grid), began);
        p.reserve_replay_write(&mut st, 0, prior, due, after - us(3));
        assert_eq!(st.reserved, 1);
        let before = p.next;
        assert!(!p.protect_buffered_age(st, None, [due, began, after, decided]));
        assert!(!p.protect_buffered_age(st, prior, [due, began, after, decided + us(2000)]));
        assert!(!p.protect_buffered_age(st, prior, [due, began, grid + tick(), decided]));
        assert_eq!(p.next, before);
        assert!(p.protect_buffered_age(st, prior, [due, began, after, decided]));
        assert_eq!(p.next, began + us(15002));
        assert_eq!(p.next + p.aligned_lead.unwrap(), grid + tick() * 2);
        assert_eq!(p.lead(), us(5000));
        let phase = p.skip_phase([due, began, after], prior.unwrap(), Some(grid), decided, (st, 0)).unwrap();
        assert_eq!(phase.proposed_lead_us, 5997);
        assert_eq!(phase.first_target_from_due_us, Some(15000));
        assert_eq!(phase.for_late_write, Some(1));
        assert_eq!(p.step(Some(grid), p.next).skipped(), 0);
        assert_eq!(p.aligned_lead, prior);
        assert_eq!(p.next, due + tick() * 3);
    }

    #[test]
    fn pitch_lead_covers_late_admissions_without_retiming_ordinary_reads() {
        let us = Duration::from_micros;
        let due = Instant::now();
        // Wake delay, through-write cost and queue admission offset
        // from start. Hold those elapsed times fixed for this check.
        for (wake, cost, enqueue) in [(4441, 159, 158), (2218, 721, 720), (818, 2177, 2040)] {
            let mut p = Pace::new(due, us(100));
            assert_eq!(p.lead(), us(1100));
            p.lead_floor = tick() / 2;
            let worker = due + p.lead();
            let began = due + us(wake);
            assert!(began + us(enqueue) < worker);
            p.aligned_lead = Some(p.lead());
            p.worked(began, began + us(cost));
            assert_eq!(p.step(Some(worker), began).skipped(), 0);
            assert_eq!(p.next, due + tick());
            assert_eq!(p.aligned_lead, Some(us(5000)));
            assert!(p.next >= began + tick() / 2);
            let next = p.next;
            p.worked(next, next + us(4250));
            assert_eq!(p.step(Some(worker + tick()), next).skipped(), 0);
            assert_eq!(p.aligned_lead, Some(us(5250)));
            assert_eq!(p.next + p.lead(), worker + tick() * 2);
        }
    }

    #[test]
    fn pitch_lead_keeps_startup_spacing_and_reports_late_or_overrun_turns() {
        let us = Duration::from_micros;
        let due = Instant::now();
        for phase in [0, 1, 239, 5000, 9060, 9999] {
            let mut p = Pace::new(due, us(100));
            p.lead_floor = tick() / 2;
            let grid = due + us(phase);
            assert_eq!(p.step(Some(grid), due).skipped(), 0);
            assert!((us(5000)..=us(15000)).contains(&(p.next - due)));
            assert_eq!((p.next + p.lead() - grid).as_micros() % 10000, 0);
            let from = p.next;
            let prior = p.aligned_lead;
            let began = from + us(9001);
            p.worked(began, began + us(700));
            let mut st = p.step(Some(grid), began);
            assert_eq!(st.spacing, 1);
            assert!(!p.retain_idle_read(&mut st, prior, [from, began, began + us(702)]));
            assert_eq!(p.next, from + tick() * 2);
            assert_eq!(p.advance_past_work(p.next + tick()), 1);
        }
    }

    #[test]
    fn pitch_lead_can_use_idle_slack_then_leave_a_tick_for_a_late_control() {
        use ps3300_midi::scheduler::OutputScheduler;
        let us = Duration::from_micros;
        let base = Instant::now();
        let grid = base + tick() / 2;
        for (wake, forecast, keep) in [(5501, 700, true), (6540, 415, true), (8470, 1030, true),
                                      (8470, 1031, false), (9000, 100, true), (9001, 100, false)] {
            let mut p = Pace::new(base, us(100));
            p.lead_floor = tick() / 2;
            let prior = Some(p.lead());
            p.aligned_lead = prior;
            let began = base + us(wake);
            let wrote = began + us(forecast);
            p.worked(began, wrote);
            let mut step = p.step(Some(grid), began);
            assert_eq!(p.retain_idle_read(&mut step, prior, [base, began, wrote + us(2)]), keep);
            if keep {
                assert_eq!(p.next, began + tick() / 2);
                assert_eq!(p.next + p.aligned_lead.unwrap(), grid + tick());
            }
        }
        // Full and shortened leads. Equality can miss a drain. Include a
        // second late wake and work spanning several complete periods.
        for (lead, wake, cost, tail, reserve) in [
            (1530, 0, 1529, 2, 0), (1530, 0, 1530, 2, 1), (1530, 1500, 40, 2, 1),
            (1530, 0, 2000, 2, 1), (1530, 0, 12000, 2, 1), (1530, 0, 31530, 2, 2),
            (5000, 0, 16000, 2, 1), (5000, 0, 16000, 21000, 0),
        ] {
            let due = grid + tick() - us(lead);
            let target = grid + tick();
            let mut p = Pace::new(due, us(100));
            p.lead_floor = tick() / 2;
            let prior = Some(us(lead));
            p.aligned_lead = prior;
            let began = due + us(wake);
            let wrote = began + us(cost);
            p.worked(began, wrote);
            let mut step = p.step(Some(target), began);
            p.protect_late_replay(&mut step, prior, us(100), [due, began, wrote], false);
            let passed = p.advance_past_work(wrote + us(tail));
            p.reserve_replay_write(&mut step, passed, prior, due, wrote);
            assert_eq!(step.reserved, reserve);
            assert_eq!(p.next + p.lead(), target + tick() * (1 + passed + step.skipped()));
            if let Some(phase) = p.skip_phase([due, began, wrote], us(lead), Some(target), base, (step, passed)) {
                assert_eq!(phase.first_target_from_due_us, Some(u128::from(lead) + 10000));
                assert_eq!(phase.for_late_write.unwrap_or(0), reserve);
                assert_eq!(phase.during_work, passed);
            }
            let mut worker = OutputScheduler::new(8);
            let mut changes = [(wrote, 21), (p.next.max(wrote + us(tail)), 49)].into_iter().peekable();
            let mut bytes = Vec::new();
            for at in (0..=8).map(|i| target + tick() * i) {
                while let Some((_, value)) = changes.next_if(|(when, _)| *when < at) {
                    worker.stage(1, 51, value);
                }
                bytes.extend(worker.drain(at));
            }
            assert_eq!(bytes, [[0xb1, 51, 21], [0xb1, 51, 49]]);
        }
    }

    #[test]
    fn pitch_lead_protects_real_overruns_and_counts_the_extra_target() {
        use ps3300_midi::scheduler::OutputScheduler;
        let us = Duration::from_micros;
        let due = Instant::now();
        for (prior, wake, cost) in [(1773, 43, 7302), (1778, 107, 7373), (2454, 4922, 3682), (1701, 62, 12346)] {
            let previous_work = us(prior) - LEAD_MARGIN;
            let mut p = Pace::new(due, previous_work);
            p.lead_floor = tick() / 2;
            let target = due + p.lead();
            p.aligned_lead = Some(p.lead());
            let prior = p.aligned_lead;
            let began = due + us(wake);
            let wrote = began + us(cost);
            p.worked(began, wrote);
            let mut step = p.step(Some(target), began);
            let exposed = p.next.max(wrote);
            assert_eq!(step.skipped(), 0);
            p.protect_late_replay(&mut step, prior, previous_work, [due, began, wrote], false);
            assert_eq!(step.skipped(), 1);
            assert_eq!(p.next + p.lead(), target + tick() * 2);
            assert_eq!(p.advance_past_work(wrote), 0);
            let phase = p.skip_phase([due, began, wrote], prior.unwrap(), Some(target), due, (step, 0)).unwrap();
            assert_eq!(phase.during_alignment, 1);
            assert_eq!(phase.first_target_from_due_us, Some(15000));
            let sends = |next: Instant| {
                let mut worker = OutputScheduler::new(8);
                let mut changes = [(wrote, 21), (next + us(100), 49)].into_iter().peekable();
                let mut bytes = Vec::new();
                for at in [target, target + tick(), target + tick() * 2] {
                    while let Some((_, value)) = changes.next_if(|(at_write, _)| *at_write <= at) {
                        worker.stage(1, 51, value);
                    }
                    bytes.extend(worker.drain(at));
                }
                bytes
            };
            assert_eq!(sends(exposed), [[0xb1, 51, 49]]);
            assert_eq!(sends(p.next), [[0xb1, 51, 21], [0xb1, 51, 49]]);
        }
    }

    #[test]
    fn pitch_lead_preserves_the_idle_margin_without_borrowing_it_for_pending_writes() {
        let us = Duration::from_micros;
        let due = Instant::now();
        for (idle, work, lost) in [(true, 1149, 0), (false, 1149, 1), (true, 1241, 0), (true, 1242, 1)] {
            let previous_work = us(717);
            let mut p = Pace::new(due, previous_work);
            p.lead_floor = tick() / 2;
            let target = due + p.lead();
            let prior = Some(p.lead());
            p.aligned_lead = prior;
            let began = due + us(4976);
            let wrote = began + us(work);
            p.worked(began, wrote);
            let mut step = p.step(Some(target), began);
            p.protect_late_replay(&mut step, prior, previous_work, [due, began, wrote], idle);
            assert_eq!(step.skipped(), lost);
            assert_eq!(p.next + p.lead(), target + tick() * (lost + 1));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_lead_is_off_by_default_and_requires_the_grid() {
        let r = rig("pitch-lead-opt-in", Some(vowel_fixture()));
        let s = &r.server;
        let mic = s.hub().input(Role::Mic).unwrap();
        let mut p = grid_replay("pitch-lead-admission");
        assert!(!p.0.pitch_lead);
        p.0.pitch_lead = true;
        p.0.pitch_grid = false;
        let refused = s.replay_voice(p).await.unwrap();
        assert!(text(&refused).contains("pitch_lead requires pitch_grid"), "{refused:?}");
        assert!(s.jobs().list().is_empty() && mic_is(s, &mic));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_fall_requires_the_replay_grid_and_supported_chromatic_settings() {
        let r = rig("pitch-fall-opt-in", Some(vowel_fixture()));
        let s = &r.server;
        let mic = s.hub().input(Role::Mic).unwrap();
        for grid in [false, true] {
            let mut p = grid_replay("pitch-fall-admission");
            assert!(!p.0.pitch_fall);
            p.0.pitch_fall = true;
            p.0.pitch_grid = grid;
            if grid { p.0.policy.as_mut().unwrap()["sung_notes"]["change_ms"] = json!(15); }
            let refused = s.replay_voice(p).await.unwrap();
            assert!(text(&refused).contains("pitch_fall requires pitch_grid"), "{refused:?}");
            assert!(s.jobs().list().is_empty() && mic_is(s, &mic));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn center_entry_accepts_the_reference_and_drops_the_buffer_on_stop() {
        let r = rig("center-entry-stop", Some(vowel_fixture()));
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let mic = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(&s);
        s.already_ran = Duration::from_secs(3600);
        write_replay_fixture(&dir.join("center.wav"), &[0.; 4800], 48_000);
        let policy: Value = serde_json::from_str(include_str!("../../../scripts/measure/probes/vowel-tracking.json")).unwrap();
        for mode in ["control", "aligned", "early"] {
            let p = replay(json!({"file":"center.wav", "policy":policy, "pitch_grid":true,
                "pitch_fall":true, "note_trace_ms":0, "center_entry":mode}));
            let result = s.replay_voice(p).await.unwrap();
            assert_ne!(result.is_error, Some(true), "{result:?}");
            let started = body(&result);
            let job = ended(&s, started["job_id"].as_str().unwrap()).await;
            let report = &job["result"]["content"];
            assert_eq!(report["replay"]["center_entry"], mode, "{job}");
            assert_eq!(report["center_entry"]["entries"]["admitted_starts"], 0);
            assert_eq!(report["center_entry"]["buffered_controls_at_stop"], 0);
            assert_eq!(report["stopped"], "pitch grid replay stopped before reading the end of the source");
            assert!(mic_is(&s, &mic) && moved_from(&s, &before).is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_fall_checks_the_file_rate_before_admission_and_keeps_the_deadline() {
        let r = rig("grid-fall-rate", Some(vowel_fixture()));
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let mic = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(&s);
        s.already_ran = Duration::from_secs(3600);
        for rate in [44_100, 48_000] {
            let mut p = grid_replay("pitch-fall-rate");
            p.0.pitch_fall = true;
            p.0.pitch_lead = true;
            p.0.file = format!("pitch-{rate}.wav");
            write_replay_fixture(&dir.join(&p.0.file), &[0.; 4800], rate);
            let result = s.replay_voice(p).await.unwrap();
            if rate != 48_000 {
                assert!(text(&result).contains("pitch_fall needs a 48 kHz replay"), "{result:?}");
                assert!(s.jobs().list().is_empty());
            } else {
                let started = body(&result);
                let job = ended(&s, started["job_id"].as_str().unwrap()).await;
                let report = &job["result"]["content"];
                assert_eq!(report["replay"]["pitch_fall"], true, "{job}");
                assert_eq!(report["replay"]["pitch_lead"], true, "{job}");
                assert_eq!(report["read_timing"]["pitch_grid"]["early_falls"], 0);
                assert_eq!(report["stopped"], "pitch grid replay stopped before reading the end of the source");
            }
            assert!(mic_is(&s, &mic) && moved_from(&s, &before).is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_grid_refuses_a_key_and_a_replacement_before_editing() {
        let r = rig("grid-owner", Some(vowel_fixture()));
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(s);
        r.fake.play_key(60, true);
        eventually("the key arrived", || !s.engine().status().keyboard_notes_seen.held.is_empty()).await;
        let no = s.replay_voice(grid_replay("held")).await.unwrap();
        assert!(text(&no).contains("release the keyboard"), "{no:?}");
        assert!(mic_is(s, &live) && moved_from(s, &before).is_empty());
        r.fake.play_key(60, false);
        eventually("the key released", || s.engine().status().keyboard_notes_seen.held.is_empty()).await;
        let started = body(&s.replay_voice(grid_replay("grid-owner")).await.unwrap());
        let id = started["job_id"].as_str().unwrap();
        running(s).await;
        let peak = || s.engine().live_patch().get(CcTarget::Panel(1), panel::DLPF_PEAK);
        let stood = peak();
        assert_ne!(stood, unit_to_cc(0.8));
        let mut policy = ramp_policy();
        policy["setup"] = json!({"all_panels":{"cutoff":0.9, "peak":0.8}});
        let update = Parameters(serde_json::from_value(json!({"job_id":id, "policy":policy})).unwrap());
        let refused = s.update_policy(update).await.unwrap();
        assert!(text(&refused).contains("keeps its original policy"), "{refused:?}");
        assert_eq!(peak(), stood, "its setup is not laid");
        assert!(lock_slot(&s.policies().get(id).unwrap()).next.is_none());
        s.jobs().cancel(id);
        s.engine().stop_and_panic();
        assert_eq!(ended(s,id).await["state"], "cancelled");
        assert!(mic_is(s, &live) && moved_from(s, &before).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_grid_deadline_before_first_read_stops_and_restores_only_the_opt_in_replay() {
        for enabled in [true, false] {
            let name = if enabled { "grid-deadline" } else { "ordinary-deadline" };
            let r = rig(name, Some(vowel_fixture()));
            let mut s = r.server.clone();
            let live = s.hub().input(Role::Mic).unwrap();
            let before = start_patch(&s);
            // Simulate waking past the deadline without delaying the test.
            s.already_ran = Duration::from_secs(3600);
            let mut params = grid_replay(name);
            params.0.pitch_grid = enabled;
            let started = body(&s.replay_voice(params).await.unwrap());
            let job = ended(&s, started["job_id"].as_str().unwrap()).await;
            let result = &job["result"]["content"];
            assert_eq!(result["read_timing"]["reads"], 0, "{job}");
            if enabled {
                assert_eq!(result["stopped"], "pitch grid replay stopped before reading the end of the source");
            } else {
                assert!(result["stopped"].is_null());
            }
            assert!(result["restored"].is_object());
            assert!(mic_is(&s, &live) && moved_from(&s, &before).is_empty());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pitch_grid_refuses_a_stale_write_and_restores() {
        let r = rig("grid-stall", Some(vowel_fixture()));
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(s);
        BEFORE_WRITE.lock().unwrap().push(("grid-stall".into(), Arc::new(|| std::thread::sleep(Duration::from_millis(30)))));
        let mut replay = grid_replay("grid-stall");
        replay.0.note_trace_ms = Some(0);
        let started = body(&s.replay_voice(replay).await.unwrap());
        let job = ended(s,started["job_id"].as_str().unwrap()).await;
        BEFORE_WRITE.lock().unwrap().retain(|(name, _)| name != "grid-stall");
        let result = &job["result"]["content"];
        assert_eq!(result["stopped"], "pitch grid replay stopped before a stale write", "{job}");
        let rows = result["note_trace"]["reads"].as_array().unwrap();
        assert!(rows.iter().all(|row| row["pitch_batch"].is_number() && row["pitch_work_us"].is_number()));
        let unfinished = rows.last().unwrap();
        assert!(unfinished["stages_us"]["decided"].is_number());
        assert_eq!(unfinished["stages_us"]["write"], Value::Null);
        for field in ["work_us", "after_write_us", "skipped_at_wake", "skipped_in_work"] {
            assert_eq!(unfinished.get(field), Some(&Value::Null), "{field}");
        }
        assert!(result["restored"].is_object());
        assert!(mic_is(s, &live) && moved_from(s, &before).is_empty());
    }

    #[test]
    fn replay_pads_only_before_the_first_sample_and_live_input_waits() {
        let (mic, mut writer) = HubInput::replay_voice("prefix", 48_000);
        let mut buf = vec![1.0; 4];
        assert!(!read_mic_window(&mic, 0, 4, true, &mut buf));
        writer.push(&[0.1, 0.2, 0.3]);
        let head = mic.written();
        writer.push(&[0.4, 0.5]);
        assert!(!read_mic_window(&mic, head, 4, false, &mut buf));
        assert!(read_mic_window(&mic, head, 4, true, &mut buf));
        assert_eq!(buf, [0., 0.1, 0.2, 0.3]);
        for replaying in [false, true] {
            assert!(read_mic_window(&mic, 4, 4, replaying, &mut buf));
            assert_eq!(buf, [0.1, 0.2, 0.3, 0.4]);
            assert!(read_mic_window(&mic, 5, 4, replaying, &mut buf));
            assert_eq!(buf, [0.2, 0.3, 0.4, 0.5]);
        }
    }

    /// A 75 ms A3 starts 5 ms into the take. Waiting for a full pulse window
    /// lost the entire vowel even with every read exactly 10 ms apart.
    #[test]
    fn replay_hears_the_opening_vowel_with_one_feeder_block_of_silence() {
        use ps3300_audio::voice::synthetic;
        let ah = synthetic::voice(48_000, 0.2, |_| Some(57.0), |_| 1.0, |_| synthetic::AH.to_vec(), None);
        let mut x = vec![0.; 48 * 200];
        x[48 * 5..48 * 80].copy_from_slice(&ah[48 * 100..48 * 175]);
        let mut spec = policy::sing_mode(policy::STAGE_SENSITIVITY_DB);
        spec.sung_notes.as_mut().unwrap().onset_ms = Some(20.0);

        let events = |prefill: usize| {
            let (mic, mut writer) = HubInput::replay_voice("early vowel", 48_000);
            writer.push(&vec![0.; prefill]);
            let policy = Policy::new(spec.clone()).unwrap();
            let mut reader = LiveVoice::new(48_000, policy.voice_gate_dbfs());
            let mut runner = Runner::new(policy);
            let mut live = HardwarePatch::default();
            let mut buf = Vec::new();
            let mut ons = Vec::new();
            for (k, samples) in x.chunks_exact(480).enumerate() {
                writer.push(samples);
                let t = (k + 1) as f64 / TICK_HZ;
                let mut inputs = PolicyInputs { time_s: t, ..Default::default() };
                if read_mic_window(&mic, mic.written(), reader.window_len() as u64, true, &mut buf) {
                    reader.set_trim_db(runner.trim_db());
                    let (f, bands) = reader.read_with_bands(&buf, runner.policy().voice_bands());
                    voice_inputs(&f, bands, &mut inputs);
                }
                for w in runner.tick(t, &inputs, &live) {
                    live.set(w.target, w.cc, w.value);
                }
                for e in runner.take_notes() {
                    if e.panel == 0 && e.velocity > 0 {
                        ons.push((k + 1, e.note));
                    }
                }
            }
            ons
        };
        let reference = events(48 * 150);
        assert!(matches!(reference.as_slice(), [(1..=8, 69)]), "{reference:?}");
        assert_eq!(events((REPLAY_BLOCK_S * 48_000.).round() as usize), reference);
    }

    /// A callback after a device fault keeps the input live. It does not
    /// make that recording suitable for comparing two speech settings.
    #[tokio::test(flavor = "multi_thread")]
    async fn saved_replay_reports_device_errors_separately_from_reader_timing() {
        let r = rig_with("replay-return-health", None, |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let sr = 48_000;
        write_replay_fixture(&dir.join("short.wav"), &vec![0.; sr as usize / 2], sr);
        for case in ["fault", "replacement", "reselected", "clean"] {
            let (synth, mut writer) = HubInput::synthetic("Test Synth", 1, sr);
            writer.stream_error(); // occurred before this run
            writer.push_timed(&[0.; 480], Duration::ZERO);
            s.hub().insert(Role::Synth, synth.clone());
            let v = body(&s.replay_voice(replay(json!({
                "file":"short.wav", "factory":"sing", "save_wav":format!("{case}.wav")
            }))).await.unwrap());
            let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}"));
            if case == "fault" {
                writer.stream_error();
                writer.push_timed(&[0.; 480], Duration::from_millis(25));
            } else if case == "replacement" {
                let (other, next) = HubInput::synthetic("Test Synth", 0, sr);
                s.hub().insert(Role::Synth, other);
                writer = next;
            } else if case == "reselected" {
                s.hub().insert(Role::Synth, HubInput::synthetic("Test Synth", 0, sr).0);
                s.hub().insert(Role::Synth, synth.clone());
            }
            synth.note_reader_overrun(); // unrelated take
            let pump = async {
                loop {
                    writer.push(&[0.05; 480]);
                    tokio::time::sleep(Duration::from_millis(9)).await;
                }
            };
            let job = tokio::select! {
                job = ended(&s, id) => job,
                _ = pump => unreachable!(),
            };
            let saved = &job["result"]["content"]["replay"]["saved"];
            let track = &saved["files"][1];
            assert_eq!(track["live"], true, "{job:#}");
            let captured = if case == "replacement" { 1 } else { 2 };
            assert_eq!(track["channel"], captured, "report the saved stream's one-based input channel");
            let health = &track["input_health"];
            let changed = matches!(case, "replacement" | "reselected");
            assert_eq!(health["same_stream"], !changed, "{case}: {saved:#}");
            assert_eq!(track["warning"].is_string(), case != "clean");
            if changed {
                assert!(health["stream_errors"].is_null());
            } else {
                assert_eq!(health["stream_errors"], u64::from(case == "fault"));
                assert_eq!(health["dropped_callbacks"], u64::from(case == "fault"));
                assert_eq!(health["dropped_frames"], if case == "fault" { 720 } else { 0 });
            }
        }
    }

    fn check_replay_stages(row: &Value) {
        let stages = &row["stages_us"];
        let mut previous = row["read_us"].as_i64().unwrap();
        for key in ["window", "voice", "snapshot", "policy", "decided", "write"] {
            if key == "write" && row["write"] == "none" {
                assert_eq!(stages.get(key), Some(&Value::Null));
                continue;
            }
            let at = stages[key].as_i64().unwrap();
            assert!(previous <= at, "{key} {row}");
            previous = at;
        }
        for n in row["notes"].as_array().unwrap() {
            assert!(previous <= n["enqueue_us"].as_i64().unwrap());
        }
        assert!(previous - row["read_us"].as_i64().unwrap() <= row["work_us"].as_i64().unwrap() + 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_trace_of_a_replay_follows_actual_samples_and_the_ports_own_messages() {
        let r = rig_with("note-trace", Some(vowel_fixture()), |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let mic = s.hub().input(Role::Mic).unwrap();
        let (ah, rate) = corpus("sing1");
        let sr = rate as usize;
        let mut x = vec![0.; sr / 4];
        x.extend_from_slice(&ah[20 * sr..21 * sr]);
        write_replay_fixture(&dir.join("ah.wav"), &x, rate);
        let ask = json!({"file":"ah.wav", "factory":"sing", "note_trace_ms":100});
        let v = body(&s.replay_voice(replay(ask)).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        assert!(mic_is(&s, &mic));
        let rep = &job["result"]["content"];
        let coverage = &rep["read_timing"]["replay_coverage"];
        assert_eq!(coverage["source_samples"], x.len(), "the original file excludes feeder padding");
        assert_eq!(coverage["sample_rate"], rate);
        let (level, spectrum) = LiveVoice::new(rate, -54.).level_and_spectrum_samples();
        assert_eq!(coverage["level"]["window_samples"], level);
        assert_eq!(coverage["spectrum"]["window_samples"], spectrum);
        assert!(coverage["source_windows"].as_u64().unwrap() > 0);
        assert_eq!(coverage["covered_samples"].as_u64().unwrap() + coverage["uncovered_samples"].as_u64().unwrap(), x.len() as u64);
        let trace = &rep["note_trace"];
        assert_eq!(trace["from_ms"], 100, "missing final trace");
        assert_eq!(trace["sample_rate"], rate);
        assert_eq!(trace["dropped_reads"], 0);
        assert_eq!(trace["dropped_notes"], 0);
        let rows = trace["reads"].as_array().unwrap();
        assert!(rows.len() > 5 && rows.len() <= 64);
        for row in rows { check_replay_stages(row); }
        assert!(rows.iter().all(|row| {
            let i = row["sample"].as_u64().unwrap();
            (100 * u64::from(rate)..600 * u64::from(rate)).contains(&(i * 1000))
        }));
        assert!(rows.windows(2).all(|p| p[0]["read_us"].as_u64() < p[1]["read_us"].as_u64()));
        assert_eq!(trace["spread_limit_semitones"], policy::SUNG_ONSET_SPREAD);
        assert!(rows.iter().any(|row| row["pending_us"].is_number() && row["sung_key"].is_null()
            && row["wait_met"] == false && row["required_us"].is_number() && row["spread_semitones"] == 0.0));
        let row = rows.iter().find(|row| row["sung_key"].is_number() && !row["notes"].as_array().unwrap().is_empty()).unwrap();
        assert!(row["pending_us"].is_null() && row["pitch_midi"].is_number());
        assert_eq!(row["write"], "accepted");
        let log = s.engine().send_log().messages_from(0).0;
        let note = &row["notes"][0];
        assert_eq!(note["dispatch"], "accepted");
        let m = log.iter().find(|m| Some(m.number) == note["message"].as_u64()).unwrap();
        let wire = m.bytes().unwrap();
        assert_eq!(wire[0] & 0xf0, 0x90);
        assert_eq!(note["channel"], (wire[0] & 15) + 1);
        assert_eq!(note["note"], wire[1]);
        assert_eq!(note["velocity"], wire[2]);
        assert!(r.fake.received().iter().any(|b| b == wire));
        let times = [&row["due_us"], &row["read_us"], &note["enqueue_us"], &note["drain_us"], &note["sent_us"]]
            .map(|v| v.as_i64().expect("the policy and worker share the same clock"));
        assert!(times.is_sorted(), "{times:?}");
        let target = row["target_grid_us"].as_i64().unwrap();
        let served = note["worker_grid_us"].as_i64().unwrap();
        assert!((1_000..=7_000).contains(&(target - times[0])));
        assert_eq!((served - target) % 10_000, 0, "same worker phase, even if the command missed its tick");
        assert!(served <= times[3]);
        assert!(row["sample_us"].is_number() && row["wake_delay_us"].is_number());
        assert!(rows.iter().all(|row| row["work_us"].is_number() && row["after_write_us"].is_number()
            && row.get("previous_wait").is_some() && row.get("pitch_batch") == Some(&Value::Null)
            && row.get("pitch_work_us") == Some(&Value::Null)));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_trace_retains_a_post_window_chord_and_the_actual_worker_tick() {
        let r = rig_with("trace-late-chord", None, |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let (ah, rate) = corpus("sing1");
        let sr = rate as usize;
        let mut x = vec![0.; 3 * sr / 4];
        x.extend_from_slice(&ah[20 * sr..21 * sr]);
        write_replay_fixture(&dir.join("late.wav"), &x, rate);
        let ask = json!({"file":"late.wav", "factory":"sing", "note_trace_ms":0});
        let v = body(&s.replay_voice(replay(ask)).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        let trace = &job["result"]["content"]["note_trace"];
        assert_eq!(trace["dropped_other_notes"], 0);
        let rows = trace["other_note_reads"].as_array().unwrap();
        for row in rows { check_replay_stages(row); }
        assert!(rows.iter().all(|r| !r["notes"].as_array().unwrap().is_empty()
            && r["sample"].as_u64().unwrap() * 2 >= u64::from(rate)));
        let row = rows.iter().find(|r| r["notes"][0]["velocity"].as_u64().unwrap() > 0).unwrap();
        assert!(row["work_us"].is_number() && row.get("previous_wait").is_some());
        let log = s.engine().send_log().messages_from(0).0;
        let target = row["target_grid_us"].as_i64().unwrap();
        for note in row["notes"].as_array().unwrap() {
            let m = log.iter().find(|m| note["message"] == m.number).unwrap();
            let wire = m.bytes().unwrap();
            assert_eq!(note["note"], wire[1]);
            assert_eq!(note["velocity"], wire[2]);
            assert_eq!(note["channel"], (wire[0] & 15) + 1);
            assert_eq!(note["dispatch"], "accepted");
            let times = [&row["read_us"], &note["enqueue_us"], &note["drain_us"], &note["sent_us"]]
                .map(|v| v.as_i64().unwrap());
            assert!(times.is_sorted());
            let served = note["worker_grid_us"].as_i64().unwrap();
            assert_eq!((served - target) % 10_000, 0);
            assert!(served <= times[2]);
        }
        assert!(s.hub().input(Role::Mic).is_none());
    }

    #[test]
    fn skipped_replay_separates_the_last_source_sample_from_the_last_window_using_it() {
        let hub = Arc::new(AudioHub::new());
        let swap = MicSwap::start(&hub, "skip-boundaries", vec![0.; 101], 44_100).unwrap();
        let feed = ReplayFeed::new(&swap);
        let at = |end| {
            let w = feed.window(end, 4, true, 1, 2);
            (w.region, w.sample, w.source_in_window)
        };
        // Before the delayed feeder starts the file, the clock is still padding.
        assert_eq!(at(340), ("pre_roll", None, Some(0)));
        swap.began.set(352).unwrap();
        assert_eq!(at(352), ("pre_roll", None, Some(0)));
        assert_eq!(at(353), ("source", Some(0), Some(1)));
        assert_eq!(at(453), ("source", Some(100), Some(4)));
        assert_eq!(at(454), ("window_overlap", Some(101), Some(3)));
        assert_eq!(at(456), ("window_overlap", Some(103), Some(1)));
        assert_eq!(at(457), ("padded_tail", Some(104), Some(0)));
        let unavailable = feed.window(454, 4, false, 1, 2);
        assert_eq!((unavailable.region, unavailable.source_in_window), ("unavailable", None));
        assert_eq!((unavailable.sample_rate, unavailable.note_events), (44_100, 2));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn skipped_replay_pins_the_read_before_a_delayed_write_and_releases_held_keys() {
        let r = rig("skip-replay", None);
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        // End inside a feeder block. Keep making control changes during the padded tail.
        write_replay_fixture(&dir.join("short.wav"), &vec![0.; 19_201], 48_000);
        let mut spec = json!(policy::talkbox());
        spec["name"] = json!("skip-replay");
        let rules = spec["rules"].as_array_mut().unwrap();
        rules.retain(|rule| rule["id"] != "bright");
        rules.push(ramp_policy()["rules"][0].clone());
        BEFORE_WRITE.lock().unwrap().push(("skip-replay".into(), Arc::new(|| {
            std::thread::sleep(Duration::from_millis(34));
        })));
        let v = body(&s.replay_voice(replay(json!({
            "file":"short.wav", "policy":spec, "hold_keys":[48], "note_trace_ms":0
        }))).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        BEFORE_WRITE.lock().unwrap().retain(|(name, _)| name != "skip-replay");
        let rep = &job["result"]["content"];
        let timing = &rep["read_timing"];
        let events = timing["first_skips"].as_array().unwrap();
        let rows = rep["note_trace"]["reads"].as_array().unwrap();
        assert!(rep["skipped_reads"].as_u64().unwrap() > 0);
        let mut active = 0;
        for event in events {
            let window = &event["phase"]["replay_window"];
            assert_eq!(window["source_samples"], 19_201, "{event}");
            assert_eq!(window["sample_rate"], 48_000);
            if let Some(row) = rows.iter().find(|row| row["read"].as_u64() == Some(event["read"].as_u64().unwrap() + 1)) {
                let next = &event["phase"]["following_window"];
                assert_eq!(next["sample"], row["sample"], "following read must use the next actual cursor");
                assert_eq!(next["window_samples"], window["window_samples"]);
            }
            if let Some(row) = rows.iter().find(|row| row["read"] == event["read"]) {
                assert_eq!(window["sample"], row["sample"]);
                if window["region"] == "source" && window["cc_changes"].as_u64().unwrap() > 0 {
                    active += 1;
                }
            }
        }
        assert!(active > 0, "{events:?}");
        let last = &timing["last_skip"]["phase"]["replay_window"];
        assert_eq!(last["region"], "padded_tail", "{last}");
        assert_eq!(last["source_in_window"], 0);
        assert!(last["cc_changes"].as_u64().unwrap() > 0, "time rules still move");
        let releases = rep["restored"]["release_dispatch"].as_array().expect("the worker's final key receipts");
        assert_eq!(releases.len(), 3);
        let sent = r.fake.received();
        for ch in 0..3u8 {
            let receipt = releases.iter().find(|m| m["panel"] == ch + 1).unwrap();
            assert_eq!(receipt["channel"], ch + 1);
            assert_eq!(receipt["note"], 48);
            assert_eq!(receipt["dispatch"], "accepted");
            assert!(receipt["message"].is_u64());
            let times = ["enqueue_us", "drain_us", "sent_us"].map(|k| receipt[k].as_i64().unwrap());
            assert!(times.is_sorted(), "{times:?}");
            for key in ["enqueue_us", "drain_us", "worker_grid_us"] {
                assert_eq!(receipt[key], releases[0][key], "one batch for all released keys");
            }
            let keys: Vec<_> = sent.iter().filter(|m| m.len() == 3 && m[0] & 15 == ch && m[1] == 48
                && matches!(m[0] & 0xf0, 0x80 | 0x90)).map(|m| m[0] & 0xf0 == 0x90 && m[2] > 0).collect();
            assert_eq!(keys, [true, false]);
        }
        assert!(s.hub().input(Role::Mic).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_trace_separates_a_decision_from_a_write_stopped_by_panic() {
        let r = rig("note-trace-panic", None);
        let s = &r.server;
        let e = s.engine().clone();
        let mut spec = policy::talkbox();
        spec.name = "trace-panic".into();
        BEFORE_WRITE.lock().unwrap().push((spec.name.clone(), Arc::new(move || {
            e.stop_and_panic();
        })));
        let v = body(&s.replay_voice(replay(json!({
            "file":"sing1", "policy":spec, "hold_keys":[48], "note_trace_ms":0
        }))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        BEFORE_WRITE.lock().unwrap().retain(|(name, _)| name != "trace-panic");
        let row = &job["result"]["content"]["note_trace"]["reads"][0];
        assert_eq!(row["write"], "refused", "{row}");
        assert!(row["stages_us"]["write"].is_number());
        assert_eq!(row["notes"][0]["note"], 48);
        assert_eq!(row["notes"][0]["dispatch"], "unobserved");
        for field in ["enqueue_us", "drain_us", "sent_us"] {
            assert!(row["notes"][0].get(field).is_none());
        }
        assert!(!r.fake.received().iter().any(|m| matches!(&m[..], [s, _, v] if s & 0xf0 == 0x90 && *v > 0)));
        assert!(s.hub().input(Role::Mic).is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn attack_trace_keeps_the_first_window_and_follows_the_right_mixer_on_the_fake_port() {
        let schema = Ps3300McpServer::full_input_schema("replay_voice").unwrap();
        assert!(schema["properties"]["attack_trace_ms"]["description"].as_str().is_some_and(|s| s.contains("500 ms")));
        let r = rig_with("air-trace", Some(vowel_fixture()), |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let dir = r.dir.join("recordings");
        std::fs::create_dir_all(&dir).unwrap();
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
        let mic = s.hub().input(Role::Mic).unwrap();
        let mut x = vec![0.; 48_000];
        for (n, v) in x[48 * 640..48 * 780].iter_mut().enumerate() {
            *v = 0.25 * (std::f32::consts::TAU * n as f32 / 10.0).sin();
        }
        write_replay_fixture(&dir.join("air.wav"), &x, 48_000);
        let spec: Value = serde_json::from_str(include_str!("../../../scripts/measure/probes/linked-center.json")).unwrap();
        let mut ask = json!({"file":"air.wav", "policy":spec, "attack_trace_ms":500});
        for params in [ask.clone(), json!({"file":"air.wav", "policy":spec, "note_trace_ms":0, "attack_trace_ms":1000})] {
            let v = s.replay_voice(replay(params)).await.unwrap();
            assert!(v.is_error == Some(true) && text(&v).contains("attack_trace_ms"), "{}", text(&v));
            assert!(mic_is(&s, &mic) && s.jobs().running().is_none());
        }
        let before = s.engine().live_patch();
        ask["note_trace_ms"] = json!(0);
        let v = body(&s.replay_voice(replay(ask)).await.unwrap());
        let job = ended(&s, v["job_id"].as_str().unwrap()).await;
        let rep = &job["result"]["content"];
        assert!(mic_is(&s, &mic));
        assert_eq!(rep["note_trace"]["from_ms"], 0);
        assert!(rep["note_trace"]["reads"].as_array().unwrap().iter().any(|a| a["sample"].as_u64().is_some_and(|n| n < 24000)));
        let a = &rep["attack_trace"];
        assert_eq!(a["from_ms"], 500);
        assert_eq!(a["dropped_reads"], 0);
        assert_eq!(a["messages_lost"], 0);
        let rows = a["reads"].as_array().unwrap();
        assert!(!rows.is_empty() && rows.len() <= 64);
        assert!(rows.iter().all(|r| (24000..48000).contains(&r["sample"].as_u64().unwrap()) && r["trim_db"].is_number()));
        let rise = rows.iter().find(|r| r["right_request"].as_u64().is_some_and(|v| v > 0)).unwrap();
        assert!(rise["high_dbfs"].is_number() && rise["reference_dbfs"].is_number());
        assert!(rise["right_applied"].as_u64().unwrap() > 0);
        assert!(rows.iter().any(|r| r["right_request"] == 0));
        assert!(rows.iter().any(|r| r["right_request"].is_null()));
        let log = s.engine().send_log().messages_from(0).0;
        let sends = a["sends"].as_array().unwrap();
        assert!(sends.iter().any(|m| m["value"].as_u64().unwrap() > 0));
        assert!(sends.iter().any(|m| m["value"] == 0));
        for m in sends {
            let msg = log.iter().find(|l| m["message"] == l.number).unwrap();
            let wire = msg.bytes().unwrap();
            assert_eq!(wire, [0xb0, mixer::CH_VOLUME[2], m["value"].as_u64().unwrap() as u8]);
            assert_eq!(m["dispatch"], "accepted");
            assert!(r.fake.received().iter().any(|bytes| bytes == wire));
        }
        assert_eq!(s.engine().live_patch(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_trace_is_opt_in_and_requires_the_policy_to_read_the_file() {
        let schema = Ps3300McpServer::full_input_schema("replay_voice").unwrap();
        assert!(schema["properties"]["note_trace_ms"]["description"].as_str().unwrap().contains("500 ms"));
        let r = rig("trace-no-voice", Some(vowel_fixture()));
        let s = &r.server;
        let mic = s.hub().input(Role::Mic).unwrap();
        let ask = json!({"file":"sing1", "policy":ramp_policy(), "note_trace_ms":0});
        let v = s.replay_voice(replay(ask)).await.unwrap();
        if let Ok(started) = serde_json::from_str::<Value>(&text(&v)) && let Some(id) = started["job_id"].as_str() {
            s.jobs().cancel(id);
            ended(s, id).await;
        }
        assert!(v.is_error == Some(true) && text(&v).contains("note_trace_ms"));
        assert!(mic_is(s, &mic));
        assert!(s.jobs().running().is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn note_trace_rejects_a_start_past_the_file_before_replacing_the_input() {
        let r = rig("note-trace-bounds", Some(vowel_fixture()));
        let s = &r.server;
        let mic = s.hub().input(Role::Mic).unwrap();
        let v = s.replay_voice(replay(json!({"file":"sing1", "factory":"talkbox", "hold_keys":[48], "note_trace_ms":u32::MAX}))).await.unwrap();
        assert!(v.is_error == Some(true) && text(&v).contains("note_trace_ms"));
        assert!(mic_is(s, &mic));
        assert!(s.jobs().running().is_none());
    }

    // Opt in with an existing controller WAV, custom policy and a fresh local report.
    // This uses the same tool handler, job, pacing and note dispatch as replay_voice.
    // Never install a live port, audio device, microphone, call output or server transport.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "local replay on fake MIDI using TRACE_REPLAY_WAV and TRACE_REPLAY_POLICY"]
    async fn trace_one_replay_on_fake_midi() {
        let path = |name| PathBuf::from(std::env::var_os(name).expect("supply the local trace paths"));
        let input = path("TRACE_REPLAY_WAV").canonicalize().unwrap();
        let policy: Value = serde_json::from_slice(&std::fs::read(path("TRACE_REPLAY_POLICY")).unwrap()).unwrap();
        let from: u32 = std::env::var("TRACE_REPLAY_FROM_MS").unwrap().parse().unwrap();
        let attack = std::env::var("TRACE_REPLAY_ATTACK_MS").ok().map(|v| v.parse::<u32>().unwrap());
        let out = path("TRACE_REPLAY_REPORT");
        let r = rig_with("trace-offline", None, |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let jail = SaveJail::new("capture_last", Some(input.parent().unwrap().into()), vec![]).require_extension("wav");
        let s = r.server.clone().with_capture_jail(jail);
        let v = body(&s.replay_voice(replay(json!({
            "file":input, "policy": policy, "note_trace_ms": from, "attack_trace_ms": attack,
            "pitch_grid":std::env::var("TRACE_REPLAY_PITCH_GRID").as_deref() == Ok("1")
        }))).await.unwrap());
        let job = ended_within(&s, v["job_id"].as_str().unwrap(), MAX_POLICY_S as u64 + 10).await;
        assert_eq!(job["state"], "done");
        let report = &job["result"]["content"];
        assert!(report["note_trace"]["reads"].as_array().is_some_and(|rows| !rows.is_empty()));
        if attack.is_some() {
            let trace = &report["attack_trace"];
            assert!(trace["reads"].as_array().is_some_and(|rows| !rows.is_empty()));
            assert_eq!(trace["same_route"], true);
            for field in ["dropped_reads", "dropped_sends", "messages_lost"] {
                assert_eq!(trace[field], 0);
            }
        }
        let mut open = std::fs::OpenOptions::new();
        open.create_new(true).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        let file = open.open(out).unwrap();
        serde_json::to_writer_pretty(&file, &json!({
            "transport":"fake MIDI", "note_trace":report["note_trace"], "read_timing":report["read_timing"],
            "attack_trace":report["attack_trace"], "latency":report["latency"],
            "stopped":report["stopped"], "restored":report["restored"],
            "skipped_reads":report["skipped_reads"], "late_ticks":report["late_ticks"]
        })).unwrap();
        file.sync_all().unwrap();
    }

    /// Whether the hub's Mic role holds `input`.
    fn mic_is(s: &Ps3300McpServer, input: &Arc<HubInput>) -> bool {
        s.hub().input(Role::Mic).is_some_and(|m| Arc::ptr_eq(&m, input))
    }

    /// Waits up to `secs` for job `id` to end.
    async fn ended_within(s: &Ps3300McpServer, id: &str, secs: u64) -> Value {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            let v = s.jobs().get(id).unwrap();
            if !matches!(v["state"].as_str(), Some("running" | "cancelling")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{id} never ended: {}", s.jobs().get(id).unwrap());
    }

    /// replay_voice on sing1b in sing mode, in real time on the fake synth, against the offline
    /// replay of the same file (`replay_offline`) at the tick phases of `PREDICT_PHASES_MS`: the
    /// report starts as many chords as every prediction; LEFT's note-ons on the wire stand no
    /// farther from the nearest prediction than two predictions stand from each other, and hold
    /// the slide's C; the report's moves lie within 2 of the predictions' range. While it runs the
    /// hub's mic is the replay, and once it ends the live mic input is back; save_wav writes the
    /// synth input and the replayed voice. An exact match is not asked: on the first run the wire
    /// held 23 note-ons against the phase-0 prediction's 24 (its first chord started a semitone
    /// high and a slide skipped a step), within what the phases differ by.
    /// Seen failing with `MicSwap::give_back` leaving the replay in the Mic role: the hub still
    /// held "replay of sing1b.wav" after the run.
    #[tokio::test(flavor = "multi_thread")]
    async fn replay_voice_plays_what_the_offline_replay_predicts_and_gives_the_mic_back() {
        // The shipped curve sends the detuned pots by CC; the table needs an edit buffer read.
        let r = rig_with("replay", Some(vowel_fixture()), |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(r.dir.join("recordings")), vec![]).require_extension("wav"));
        let live = s.hub().input(Role::Mic).unwrap();
        // A synth input delivering silence, as the hub's always-on synth input does.
        let (synth, mut w) = HubInput::synthetic("Test Synth", 0, 48_000);
        s.hub().insert(Role::Synth, synth);
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0usize;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * 48_000.0) as usize;
                while pushed < due {
                    w.push(&[0.0; 480]);
                    pushed += 480;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        // The offline predictions, one thread per tick phase, made while the replay runs.
        let (x, sr) = corpus("sing1b");
        let x = Arc::new(x);
        let predicting: Vec<std::thread::JoinHandle<(Vec<u8>, usize, usize)>> = PREDICT_PHASES_MS
            .iter()
            .map(|&ms| {
                let x = x.clone();
                std::thread::spawn(move || predicted(&x, sr, ms, policy::sing_mode(policy::STAGE_SENSITIVITY_DB)))
            })
            .collect();
        let started = Instant::now();
        let v = body(&s.replay_voice(replay(json!({"file": "sing1b", "factory": "sing", "save_wav": "replay/sing1b.wav"}))).await.unwrap());
        assert_eq!(v["replay"]["sample_rate"], 48_000, "{v:#}");
        assert_eq!(v["mic"]["device"], "replay of sing1b.wav", "{v:#}");
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert!(s.hub().input(Role::Mic).is_some_and(|m| m.device == "replay of sing1b.wav"), "the replay holds the mic while it runs");
        let job = ended_within(&s, v["job_id"].as_str().unwrap(), 60).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let rep = &job["result"]["content"];
        assert!(mic_is(&s, &live), "the live mic input is back: {:?}", s.hub().input(Role::Mic).map(|m| m.device.clone()));
        assert!(rep["replay"]["mic"].as_str().unwrap().contains("is back"), "{rep:#}");
        let predictions: Vec<(Vec<u8>, usize, usize)> = predicting.into_iter().map(|h| h.join().unwrap()).collect();
        let starts = predictions[0].1;
        assert!(predictions.iter().all(|p| p.1 == starts), "every phase starts as many chords: {predictions:?}");
        let got: Vec<u8> = notes_after(&r.fake, started).iter().filter(|m| m.0 == 0x90 && m.2 > 0).map(|m| m.1).collect();
        // A real-time run's ticks fall at any phase and jitter, so it may stand from the nearest
        // prediction as far as two predictions stand from each other.
        let spread = predictions.iter().flat_map(|a| predictions.iter().map(move |b| edit_distance(&a.0, &b.0))).max().unwrap();
        let nearest = predictions.iter().map(|p| edit_distance(&got, &p.0)).min().unwrap();
        assert!(nearest <= spread.max(1), "LEFT's note-ons {got:?} are {nearest} edits from the nearest prediction, which differ by up to {spread}: {predictions:?}");
        assert_eq!(rep["sung"]["notes_started"], json!(starts), "{rep:#}");
        let (lo, hi) = (predictions.iter().map(|p| p.2).min().unwrap(), predictions.iter().map(|p| p.2).max().unwrap());
        let moved = rep["sung"]["moves"].as_u64().unwrap() as usize;
        assert!(moved + 2 >= lo && moved <= hi + 2, "{moved} moves against {lo} to {hi} predicted");
        assert!(got.contains(&60), "the slide's C: {got:?}");
        let files = rep["replay"]["saved"]["files"].as_array().unwrap_or_else(|| panic!("{rep:#}"));
        assert_eq!(files.len(), 2, "{rep:#}");
        let (voice, vsr) = wav::read_mono(Path::new(files[0]["saved_wav"].as_str().unwrap()), None).unwrap();
        assert_eq!(vsr, 48_000);
        let secs = voice.len() as f64 / 48_000.0;
        assert!(secs > 25.0 && secs <= 26.6, "{secs} s of replayed voice");
        assert!(r.dir.join("recordings/replay/sing1b_synth.wav").is_file() && r.dir.join("recordings/replay/sing1b_mic.wav").is_file());
    }

    /// A pot the person moves between a run's refusal check and its detune keeps its place, under
    /// the curve and by dump under a measured table, and the other panels are detuned. The run's
    /// answer names it.
    #[tokio::test]
    async fn a_run_s_detune_leaves_a_pot_moved_since_its_check() {
        let table = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-core/tests/fixtures/pot_law_synthetic.json");
        for (tag, law) in [("curve", ps3300_core::pot_law::InUse::CURVE), ("table", ps3300_core::pot_law::InUse::read(&table))] {
            let by_dump = law.table();
            assert_eq!(by_dump, tag == "table");
            let r = rig_with(&format!("late-pot-{tag}"), None, |c| c.pot_law = law);
            let (s, e) = (&r.server, r.server.engine());
            r.fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(13, "Glass Pad"));
            e.request_current_dump();
            let until = Instant::now() + Duration::from_secs(2);
            while !e.has_edit_buffer() && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(e.has_edit_buffer());
            let (left, pot) = (CcTarget::Panel(0), panel::TEMPERAMENT[3]);
            e.write(|st| {
                st.hands.touched(left, pot, Instant::now());
                st.set_cc_live(left, pot, 90);
            });
            let before = e.live_patch();
            let v = s.detune_restorable(e.arm_restore(), [30.0, 0.0, -30.0], "test", false);
            assert_eq!(v["pots_by"].as_str().unwrap().starts_with("41h"), by_dump, "{v:#}");
            let after = e.live_patch();
            assert_eq!(after.get(left, pot), 90, "{tag}");
            let right = CcTarget::Panel(2);
            assert!(panel::TEMPERAMENT.iter().any(|&cc| after.get(right, cc) != before.get(right, cc)), "{tag}: RIGHT is detuned");
            let said = s.name_kept(ok(json!({})).unwrap());
            assert!(body(&said)["kept_by_hand"]["controls"][0].as_str().unwrap().starts_with("panel_1.temperament"), "{tag}: {said:?}");
        }
    }

    /// A replay cancelled mid-run stops through the PANIC with its fields back, and the live mic
    /// input is back in the hub. Seen failing with `MicSwap::give_back` leaving the replay in the
    /// Mic role: the hub still held "replay of sing1.wav". Its answer and its job name the file and
    /// none of the folders above it. Seen failing with `Replay::about` giving the whole path.
    #[tokio::test(flavor = "multi_thread")]
    async fn replay_voice_cancelled_mid_run_gives_the_mic_back() {
        let r = rig("replay-cancel", Some(vowel_fixture()));
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(s);
        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox"}))).await.unwrap());
        assert_eq!(v["replay"]["file"], "sing1.wav", "{v:#}");
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(!mic_is(s, &live), "the replay holds the mic");
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert!(mic_is(s, &live), "the live mic input is back: {:?}", s.hub().input(Role::Mic).map(|m| m.device.clone()));
        assert!(job["result"]["content"]["replay"]["mic"].as_str().unwrap().contains("is back"), "{job:#}");
        assert_eq!(job["result"]["content"]["replay"]["file"], "sing1.wav", "{job:#}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{job:#}");
    }

    /// A replay whose loop hangs past the grace is dropped by its job, and the loop's own thread
    /// ends it once it moves again: the live mic is back, the files are saved, update_policy finds
    /// no run and the fields the run moved are back. Seen failing with the end run after the wait
    /// for the thread, as it was: no file was saved. With only a drop guard on the waiting side, the
    /// mic came back while the loop still ran.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_dropped_by_its_job_is_ended_by_its_own_thread() {
        let r = rig("replay-hung", Some(vowel_fixture()));
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(r.dir.join("recordings")), vec![]).require_extension("wav"));
        let live = s.hub().input(Role::Mic).unwrap();
        let before = start_patch(&s);
        s.jobs().set_grace(Duration::from_millis(100));
        let hang = Hang::on("hung");
        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "policy": hang.policy(), "save_wav": "hung.wav"}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let job = hang.dropped_by_its_job(&s, &id).await;
        assert!(job["reason"].as_str().is_some_and(|w| w.contains("may still be running")), "{job:#}");
        assert!(!mic_is(&s, &live) && s.policies().get(&id).is_some(), "the loop still runs");
        hang.open();
        // The files are the last thing the end does.
        let saved = r.dir.join("recordings/hung_mic.wav");
        eventually("the files are saved", || wav::read_mono(&saved, None).is_ok()).await;
        assert!(mic_is(&s, &live), "the live mic input is back");
        assert!(s.policies().get(&id).is_none(), "the run is gone for update_policy");
        assert!(s.engine().policy_status().is_none());
        assert_eq!(moved_from(&s, &before), Vec::<String>::new());
    }

    /// Holds the loop of the policy called `name` in its first write until it is opened or dropped,
    /// or for 20 s at most, since a test's runtime waits for the thread.
    struct Hang {
        name: &'static str,
        hung: Arc<AtomicBool>,
        gate: Arc<AtomicBool>,
    }

    impl Hang {
        fn on(name: &'static str) -> Self {
            let (hung, gate) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
            let (hangs, opened) = (hung.clone(), gate.clone());
            BEFORE_WRITE.lock().unwrap().push((name.to_string(), Arc::new(move || {
                hangs.store(true, Ordering::SeqCst);
                let since = Instant::now();
                while !opened.load(Ordering::SeqCst) && since.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            })));
            Self { name, hung, gate }
        }

        /// The ramp under this hang's name.
        fn policy(&self) -> Value {
            let mut policy = ramp_policy();
            policy["name"] = json!(self.name);
            policy
        }

        /// Wait for the loop to hang, cancel its job as cancel_job does, and return the job once it
        /// has ended without the loop.
        async fn dropped_by_its_job(&self, s: &Ps3300McpServer, id: &str) -> Value {
            eventually("the loop hangs", || self.hung.load(Ordering::SeqCst)).await;
            s.jobs().cancel(id);
            s.engine().stop_and_panic();
            ended(s, id).await
        }

        fn open(&self) {
            self.gate.store(true, Ordering::SeqCst);
        }
    }

    impl Drop for Hang {
        fn drop(&mut self) {
            self.open();
            BEFORE_WRITE.lock().unwrap_or_else(|e| e.into_inner()).retain(|(name, _)| name != self.name);
        }
    }

    async fn eventually(what: &str, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < until, "never: {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A run with the vocoder whose loop hangs past the grace: its job ends with the vocoder off,
    /// though the thread still lives, and the thread then saves the words made until then, the
    /// file as long as the synth's. Seen failing with the waiting side's hold (`CutsVocoder`) out:
    /// the vocoder was still on once the job read cancelled.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_hung_run_s_vocoder_stops_with_its_job_and_keeps_its_words() {
        let sr = 48_000;
        let (_r, s, _home, recordings) = words_rig("vocoder-hung", sr);
        let line: Vec<f32> = (0..20 * u64::from(sr)).map(|i| noise(2, i)).collect();
        write_replay_fixture(&recordings.join("line.wav"), &line, sr);
        s.jobs().set_grace(Duration::from_millis(100));
        let hang = Hang::on("hung words");
        let mut policy = hang.policy();
        policy["vocoder"] = json!(true);
        let v = body(&s.replay_voice(replay(json!({"file": "line.wav", "policy": policy, "save_wav": "hung.wav"}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
        eventually("a second of words", || s.hub().vocoded().is_some_and(|o| o.written() > u64::from(sr))).await;
        let job = hang.dropped_by_its_job(&s, &id).await;
        assert_eq!(job["state"], "cancelled", "{job:#}");
        assert!(s.policies().get(&id).is_some(), "the loop still runs");
        assert!(s.hub().vocoded().is_none(), "the vocoder is off once the job has ended");
        hang.open();
        // The words are the last file written.
        let saved = recordings.join(format!("hung_{VOCODER_STEM}.wav"));
        eventually("the words are saved", || wav::read_mono(&saved, None).is_ok_and(|(x, _)| !x.is_empty())).await;
        let (words, _) = wav::read_mono(&saved, None).unwrap();
        let (synth, _) = wav::read_mono(&recordings.join("hung_synth.wav"), None).unwrap();
        assert_eq!(words.len(), synth.len());
        assert!(rms(&words, sr, 0.3, 0.8) > 0.01, "the words before the stop are in the file");
    }

    #[test]
    fn replay_cannot_displace_a_mic_reserved_after_preflight() {
        let r = rig("reserved-mic", Some((vec![0.1; 1600], 16_000)));
        loud_synth_input(&r);
        let hub = r.server.hub();
        hub.set_call_private(true);
        let mic = hub.input(Role::Mic).unwrap();
        let guard = hub.private_instrument(&mic).unwrap();
        let attempt = MicSwap::start(hub, "reserved", vec![0.1; 160], 16_000);
        assert!(mic_is(&r.server, &mic), "a refused replay must never replace the live mic");
        assert!(hub.instrument_return().is_some() && hub.call_private());
        assert!(attempt.is_err());
        drop(guard);
        let replay = MicSwap::start(hub, "available", vec![0.1; 160], 16_000).unwrap();
        assert!(!mic_is(&r.server, &mic));
        drop(replay);
        assert!(mic_is(&r.server, &mic) && hub.call_private());
    }

    /// Both requests have passed preflight. The losing one must never
    /// expose the live mic while the first still owns the replay.
    #[test]
    fn a_second_replay_cannot_restore_live_input_over_the_first() {
        for mic in [true, false] {
            let hub = Arc::new(AudioHub::new());
            let live = mic.then(|| HubInput::synthetic("live", 0, 16_000).0);
            if let Some(live) = &live {
                hub.insert(Role::Mic, live.clone());
            }
            let swap = |name: &str| MicSwap::start(&hub, name, vec![0.1; 160], 16_000);
            let one = swap("one").unwrap();
            let last_input = one.input.clone();
            let refused = swap("two").is_err();
            assert!(hub.input(Role::Mic).is_some_and(|m| Arc::ptr_eq(&m, &last_input)));
            assert!(refused && mic_is_replayed(&hub).1);
            drop(one);
            assert!(!last_input.is_open(), "the removed replay must report that it closed");
            let now = hub.input(Role::Mic);
            let back = match (&now, &live) {
                (Some(now), Some(live)) => Arc::ptr_eq(now, live),
                (None, None) => true,
                _ => false,
            };
            assert!(back, "mic {mic}: the role holds {:?}", now.map(|m| m.device.clone()));
            drop(swap("next").unwrap());
        }
    }

    /// While a run lives past its job, no replay takes the Mic role from it and no run starts, also
    /// in the moment after it left the engine's status, when only its slot is kept. Seen failing
    /// with `run_still_lives` out of replay_voice (the refused call swapped the mic), and with it
    /// asking the status alone (the replay started).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_that_outlives_its_job_keeps_the_next_one_out() {
        let r = rig("still-lives", Some(vowel_fixture()));
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        s.jobs().set_grace(Duration::from_millis(100));
        let refused = async |says: &str| {
            let (lines, guard) = crate::test_log::capture();
            let no = s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox"}))).await.unwrap();
            drop(guard);
            assert!(no.is_error == Some(true) && text(&no).contains(says), "{}", text(&no));
            assert_eq!(lines.with(&["mic role holds the replay"]), Vec::<String>::new(), "the refused call swapped the mic");
            let no = s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 1}))).await.unwrap();
            assert!(no.is_error == Some(true) && text(&no).contains(says), "{}", text(&no));
        };
        let hang = Hang::on("outlives");
        let v = body(&s.run_policy(run(json!({"policy": hang.policy(), "duration_s": 60}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        hang.dropped_by_its_job(s, &id).await;
        refused("policy outlives is running").await;
        hang.open();
        eventually("the run is over", || s.policies().get(&id).is_none()).await;
        // Out of the status, its slot still kept: its mic may not be back.
        let slot = new_slot(true, false);
        s.policies().insert("job-ending", slot.clone());
        refused("still ending").await;
        assert!(mic_is(s, &live));
        s.policies().remove(&slot);
        let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 1}))).await.unwrap());
        ended(s, v["job_id"].as_str().unwrap()).await;
    }

    /// Once a stop has put a run's fields back, update_policy applies nothing and says the run has
    /// stopped, though its loop still hangs. Seen failing with the setup written whether or not the
    /// restore was armed: the call succeeded, and the cutoff stayed moved after the run.
    #[tokio::test(flavor = "multi_thread")]
    async fn update_policy_applies_nothing_once_the_runs_fields_are_back() {
        let r = rig("update-after-panic", None);
        let s = &r.server;
        let before = start_patch(s);
        s.jobs().set_grace(Duration::from_millis(100));
        let hang = Hang::on("panicked");
        let v = body(&s.run_policy(run(json!({"policy": hang.policy(), "duration_s": 60}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        hang.dropped_by_its_job(s, &id).await;
        let mut policy = ramp_policy();
        policy["setup"] = json!({"all_panels": {"cutoff": 0.9}});
        let update = Parameters(serde_json::from_value::<UpdatePolicyParams>(json!({"job_id": id, "policy": policy})).unwrap());
        let (lines, guard) = crate::test_log::capture();
        let no = s.update_policy(update).await.unwrap();
        drop(guard);
        assert!(no.is_error == Some(true) && text(&no).contains("has stopped. Nothing was applied"), "{}", text(&no));
        assert_eq!(lines.with(&["WARN", "update_policy refused"]).len(), 1, "{:?}", lines.all());
        assert_eq!(moved_from(s, &before), Vec::<String>::new());
        hang.open();
        eventually("the run is over", || s.policies().get(&id).is_none()).await;
        assert_eq!(moved_from(s, &before), Vec::<String>::new());
    }

    /// A PANIC between a run's restore and its first edits leaves neither the setup nor the detune
    /// behind, by CC and by dump. Seen failing with the detune written through `Engine::write_pots`
    /// and `Engine::write`, which ask for no run: the pots were set.
    #[tokio::test]
    async fn a_run_stopped_as_it_starts_leaves_no_setup_and_no_detune() {
        let table = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-core/tests/fixtures/pot_law_synthetic.json");
        for (tag, law) in [("curve", ps3300_core::pot_law::InUse::CURVE), ("table", ps3300_core::pot_law::InUse::read(&table))] {
            let r = rig_with(&format!("stopped-start-{tag}"), None, |c| c.pot_law = law);
            let (s, e) = (&r.server, r.server.engine());
            r.fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(13, "Glass Pad"));
            e.request_current_dump();
            eventually("the edit buffer is read", || e.has_edit_buffer() && e.pots_on_synth(0).is_some()).await;
            let (before, pots) = (e.live_patch(), [0, 1, 2].map(|p| e.pots_on_synth(p)));
            let ticket = e.arm_restore();
            e.stop_and_panic();
            let setup = serde_json::from_value(json!({"all_panels": {"cutoff": 0.9}})).unwrap();
            assert!(s.setup_restorable(ticket, Some(&setup), false).is_none(), "{tag}");
            let v = s.detune_restorable(ticket, [30.0, 0.0, -30.0], "test", false);
            assert_eq!(v["pots_by"], "not set: the run was stopped first", "{v:#}");
            assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{tag}");
            // And on the synth, once a dump asked for after them has left.
            if tag == "table"
                && let [Some(first), ..] = pots
            {
                let ((), left) = e.write_pots(&[(0, first)], |_| {}).unwrap();
                crate::jobs::blocking(move || left.recv_timeout(Duration::from_secs(20))).await.unwrap().unwrap().unwrap();
                assert_eq!([0, 1, 2].map(|p| e.pots_on_synth(p)), pots, "{tag}");
            }
        }
    }

    /// A run stopped as it detunes, with the detune of the run before it still on the synth, leaves
    /// the pots from before both. The first run's put-back waits a tick, or as long as a slot write,
    /// and the PANIC comes before the second run's pots are set or after. Seen failing with the
    /// pots under a run (`Engine::under_run`) taken from those the synth held: the first run's
    /// stayed.
    #[tokio::test]
    async fn a_run_stopped_as_it_starts_does_not_keep_the_detune_of_the_run_before() {
        let table = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-core/tests/fixtures/pot_law_synthetic.json");
        for (writing, panic_first) in [(true, true), (true, false), (false, true)] {
            let case = format!("slot write {writing}, PANIC before the notes {panic_first}");
            let r = rig_with(&format!("two-detunes-{writing}-{panic_first}"), None, |c| c.pot_law = ps3300_core::pot_law::InUse::read(&table));
            let (s, e) = (&r.server, r.server.engine());
            r.fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(13, "Glass Pad"));
            e.request_current_dump();
            eventually("the edit buffer is read", || e.has_edit_buffer() && e.pots_on_synth(0).is_some()).await;
            let held = || [0, 1, 2].map(|p| e.pots_on_synth(p).unwrap());
            let (before, pots) = (e.live_patch(), held());
            let first = e.arm_restore();
            s.detune_restorable(first, [30.0, 0.0, -30.0], "first", false);
            eventually("the first detune is out", || held().iter().zip(&pots).all(|(now, was)| now != was)).await;
            let lock = writing.then(|| e.try_lock_slot_write().unwrap());
            e.finish_restore(first).unwrap();
            let second = e.arm_restore();
            if panic_first {
                e.stop_and_panic();
            }
            s.detune_restorable(second, [10.0, 20.0, -10.0], "second", false);
            if !panic_first {
                e.stop_and_panic();
            }
            drop(lock);
            assert_eq!(moved_from(s, &before), Vec::<String>::new(), "{case}");
            eventually("the pots are back", || held() == pots).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(held(), pots, "{case}: they stay");
        }
    }

    /// A job can finish while the worker is still draining the restore.
    /// A start that passed preflight earlier must also leave that return intact.
    #[tokio::test(flavor = "multi_thread")]
    async fn policy_admission_preserves_a_pending_exact_return_even_after_preflight() {
        let left = CcTarget::Panel(0);
        let mut home = ps3300_midi::ProgramImage::from_patch(&Default::default());
        assert!(home.set_ten_bit(left, panel::SG_FINE, 536));
        let device = FakeSynth::with_panel_response(home.clone());
        let r = rig_with("admission-return", None, |c| {
            c.fake_synth = Some(device.clone());
            c.adopt_edit_buffer = true;
        });
        let s = r.server.new_session();
        let e = s.engine();
        eventually("original edit buffer", || e.image_on_synth().as_ref() == Some(&home)).await;
        let policy = Policy::new(serde_json::from_value(ramp_policy()).unwrap()).unwrap();
        let cleared = s.policy_can_start(&policy).unwrap();
        let ticket = e.arm_restore();
        let setup = new_slot(false, false);
        lock_slot(&setup).ticket = Some(ticket);
        s.policies().insert("being-set-up", setup.clone());
        assert!(s.run_still_lives().unwrap().contains("is starting"));
        s.policies().remove(&setup);
        e.write_restorable(ticket, &[(left, panel::SG_FINE, 88)], &[]).unwrap();
        eventually("first policy reached the fake port", || e.policy_return().0
            && device.edit_buffer().unwrap().cc(left, panel::SG_FINE) == Some(88)).await;
        let (paused, ready) = std::sync::mpsc::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let once = Mutex::new(Some(wait));
        e.set_repaint_callback(move || {
            if std::thread::current().name() == Some("ps3300-midi-worker")
                && let Some(wait) = once.lock().unwrap().take()
            {
                let _ = paused.send(());
                let _ = wait.recv_timeout(Duration::from_secs(5));
            }
        });
        device.send_cc(0, mixer::SH_SYNCHRO, home.cc(CcTarget::Mixer, mixer::SH_SYNCHRO).unwrap());
        ready.recv_timeout(Duration::from_secs(5)).expect("fake worker paused");
        e.finish_restore(ticket).unwrap();
        let before = e.read(|st| st.history.len());
        let early = s.policy_can_start(&policy).err();
        let late = s.start_policy(None, policy, Some(Duration::from_secs(1)), cleared);
        resume.send(()).unwrap();
        assert!(early.as_deref().is_some_and(|why| why.contains("10-bit")), "{early:?}");
        assert!(late.unwrap_err().contains("10-bit"));
        eventually("the refused job ended", || r.server.window_run_refusal().is_none()).await;
        assert!(s.policies().kept().is_none());
        assert_eq!(e.read(|st| st.history.len()), before);
        eventually("original low bits back", || !e.policy_return().0).await;
        assert_eq!(device.edit_buffer().as_ref(), Some(&home));
        assert_eq!(e.policy_return(), (false, 0));
        assert!(s.run_still_lives().is_none());
    }

    /// Bright and Low both came back at [540, 564, 540] with
    /// zero changed CCs. Run the real setup path, including its pitch resend.
    #[tokio::test(flavor = "multi_thread")]
    async fn chirp_setup_returns_the_three_fine_settings_after_the_pitch_resend() {
        for original in [[536, 560, 536], [512, 512, 512]] {
            let mut home = ps3300_midi::ProgramImage::from_patch(&Default::default());
            for (p, x) in original.into_iter().enumerate() {
                assert!(home.set_ten_bit(CcTarget::Panel(p as u8), panel::SG_FINE, x));
            }
            assert!(home.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, 661));
            let device = FakeSynth::with_panel_response(home.clone());
            let r = rig_with("chirp-pitch-return", None, |c| {
                c.fake_synth = Some(device.clone());
                c.adopt_edit_buffer = true;
            });
            let engine = r.server.engine();
            eventually("original edit buffer", || engine.image_on_synth() == Some(home.clone())).await;
            let fine = || {
                let image = device.edit_buffer().unwrap();
                [0, 1, 2].map(|p| image.ten_bit(CcTarget::Panel(p), panel::SG_FINE).unwrap())
            };
            let ticket = engine.arm_restore();
            let setup = policy::chirp_mode(6.0).setup.unwrap();
            r.server.setup_restorable(ticket, Some(&setup), false).unwrap();
            eventually("including a FINE that already reads CC 64", || fine() == [516; 3]).await;
            assert!(engine.finish_restore(ticket).is_some());
            eventually("ordinary restore", || device.edit_buffer().unwrap().patch() == home.patch()).await;
            // The exact return may follow the last CC on the next worker tick.
            let until = Instant::now() + Duration::from_secs(1);
            while device.edit_buffer().as_ref() != Some(&home) && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(fine(), original);
            assert_eq!(device.edit_buffer(), Some(home));
        }
    }

    /// A run whose job is gone before it is let go ends there: its setup is put back, and nothing
    /// keeps it for update_policy. Seen failing with `let_go` putting nothing back: the cutoff
    /// stayed where the setup left it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_whose_job_is_gone_is_ended_before_it_begins() {
        let r = rig("no-runner", None);
        let s = &r.server;
        let before = start_patch(s);
        let slot = new_slot(false, false);
        s.policies().insert("job-1", slot.clone());
        let ticket = s.engine().arm_restore();
        lock_slot(&slot).ticket = Some(ticket);
        let setup = serde_json::from_value(json!({"all_panels": {"cutoff": 0.9}})).unwrap();
        s.setup_restorable(ticket, Some(&setup), false);
        assert!(!moved_from(s, &before).is_empty(), "the setup moved the cutoff");
        let (go, wait) = std::sync::mpsc::channel();
        drop(wait);
        let why = let_go(s, &slot, &go, ticket, "ramp").unwrap_err();
        assert!(why.contains("nothing played"), "{why}");
        assert_eq!(moved_from(s, &before), Vec::<String>::new());
        assert!(s.policies().get("job-1").is_none() && lock_slot(&slot).ended);
    }

    /// A replay asked for while another runs is refused without taking the Mic role, so the
    /// running replay keeps it and gives the live mic back when it ends.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_refused_while_another_runs_leaves_the_mic_alone() {
        let r = rig("replay-busy", Some(vowel_fixture()));
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox"}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        let held = s.hub().input(Role::Mic).unwrap();
        let (lines, guard) = crate::test_log::capture();
        let refused = s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox"}))).await.unwrap();
        drop(guard);
        assert!(refused.is_error == Some(true) && text(&refused).contains("one job runs at a time"), "{}", text(&refused));
        assert_eq!(lines.with(&["mic role holds the replay"]), Vec::<String>::new(), "the refused call swapped the mic");
        assert!(mic_is(s, &held), "the running replay keeps the mic");
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        ended(s, &id).await;
        assert!(mic_is(s, &live), "the live mic input is back: {:?}", s.hub().input(Role::Mic).map(|m| m.device.clone()));
    }

    /// A replay with hold_keys plays the key on LEFT (channel 1) as a hand on the keyboard would,
    /// Talkbox copies it to CENTER and RIGHT, and a run stopped with no PANIC (the saver turned
    /// off) releases it on all three. Seen failing with `play_keys` reading the replay the job had
    /// already taken (no note-on for 48 reached the synth), and with Talkbox's mirror off (no
    /// note-on for 48 on channel 2). A key the synth does not sound is refused by name. Seen failing
    /// with every MIDI key to 127 let through: 47 started a run that played it nowhere.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_holds_its_keys_and_lets_them_go_when_it_stops() {
        let r = rig("replay-keys", Some(vowel_fixture()));
        let s = &r.server;
        for bad in [47, 97, 200] {
            let refused = s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox", "hold_keys": [48, bad]}))).await.unwrap();
            let why = format!("hold_keys: {bad} is not a key the synth sounds, 48 to 96");
            assert!(refused.is_error == Some(true) && text(&refused).contains(&why), "{}", text(&refused));
        }
        let from = r.fake.received().len();
        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox", "hold_keys": [48]}))).await.unwrap());
        assert_eq!(v["replay"]["hold_keys"], json!([48]), "{v:#}");
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        tokio::time::sleep(Duration::from_millis(2000)).await;
        let is_on =|m: &[u8], ch: u8| m.len() == 3 && m[0] == 0x90 | ch && m[1] == 48 && m[2] > 0;
        let is_off = |m: &[u8], ch: u8| m.len() == 3 && m[1] == 48 && (m[0] == 0x80 | ch || (m[0] == 0x90 | ch && m[2] == 0));
        let sent = r.fake.received_since(from);
        // Talkbox on a multi-channel synth plays the keys on all three panels by default.
        for ch in 0..3u8 {
            assert!(sent.iter().any(|m| is_on(m, ch)), "no note-on for 48 on channel {}: {sent:?}", ch + 1);
        }
        // A stop with no PANIC, so only the run's own release can let the key go.
        let at = r.fake.received().len();
        s.engine().write(|st| st.limiter.speaker_saver = false);
        let job = ended(s, &id).await;
        assert!(job.to_string().contains("speaker saver was turned off"), "{job:#}");
        let after = r.fake.received_since(at);
        for ch in 0..3u8 {
            assert!(after.iter().any(|m| is_off(m, ch)), "48 not let go on channel {}: {after:?}", ch + 1);
        }
        assert!(!after.iter().any(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == 123), "a PANIC let it go, not the run: {after:?}");
    }

    /// On a single-channel synth the keyboard plays every panel, so Talkbox copies nothing and
    /// still starts: the held key goes out on the one channel and no other. Seen failing with
    /// `on_this_synth` left out of the start: the copies went out on channels 2 and 3.
    #[tokio::test(flavor = "multi_thread")]
    async fn talkbox_copies_no_keys_on_a_single_channel_synth() {
        let r = rig_with("talkbox-single", Some(vowel_fixture()), |c| c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false });
        let s = &r.server;
        let from = r.fake.received().len();
        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox", "hold_keys": [48]}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        tokio::time::sleep(Duration::from_millis(2000)).await;
        let sent = r.fake.received_since(from);
        let on = |m: &[u8], ch: u8| m.len() == 3 && m[0] == 0x90 | ch && m[1] == 48 && m[2] > 0;
        assert!(sent.iter().any(|m| on(m, 0)), "the held key plays: {sent:?}");
        assert!(!sent.iter().any(|m| on(m, 1) || on(m, 2)), "no copies on a single-channel synth: {sent:?}");
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        ended(s, &id).await;
    }

    /// A mode on a mic that hears the synth from speakers takes it out and says so; a replayed
    /// take, which does not hold the synth playing now, is read as it was recorded. Seen failing
    /// with `echo.follow` left out (the live run reported no echo) and with `replaying` ignored
    /// (the replay reported one).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_live_mode_takes_the_synth_out_of_the_mic_and_a_replay_does_not() {
        const SR: usize = 48_000;
        let r = rig("echo", None);
        let s = &r.server;
        let (mic, mut mic_w) = HubInput::synthetic("Test Mic", 0, SR as u32);
        let (synth, mut synth_w) = HubInput::synthetic("Test Synth", 0, SR as u32);
        mic_w.push(&[0.0; 480]);
        synth_w.push(&[0.0; 480]);
        s.hub().insert(Role::Mic, mic);
        s.hub().insert(Role::Synth, synth);
        s.hub().agent_record_mic.set_from_window(true);
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            // A saw that steps in pitch; the mic hears it 30 ms late.
            let saw = |i: usize| {
                let hz = [110.0, 146.8, 98.0, 164.8][i / (SR / 3) % 4];
                ((i as f64 * hz / SR as f64).fract() as f32 - 0.5) * 0.3
            };
            let start = Instant::now();
            let mut at = SR;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * SR as f64) as usize + SR;
                while at < due {
                    synth_w.push(&(at..at + 480).map(saw).collect::<Vec<_>>());
                    mic_w.push(&(at..at + 480).map(|i| 0.4 * saw(i - SR * 3 / 100)).collect::<Vec<_>>());
                    at += 480;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 4.0}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let echo = &job["result"]["content"]["echo"];
        assert_eq!(echo["removing_pct"], 100, "{job:#}");
        assert!(echo["against_voice_db"].as_f64().is_some_and(|db| db > 0.0), "the mic holds nothing but the synth: {echo}");

        let v = body(&s.replay_voice(replay(json!({"file": "sing1", "factory": "talkbox"}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        running(s).await;
        tokio::time::sleep(Duration::from_millis(2000)).await;
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        let job = ended(s, &id).await;
        let content = job["result"]["content"].as_object().unwrap_or_else(|| panic!("{job:#}"));
        assert!(content.contains_key("echo") && content["echo"].is_null(), "{job:#}");
    }

    /// Refusals: a file outside corpus/voice and the input roots, an unknown mode, a sensitivity
    /// out of range, and sing on a single-channel synth, which is refused after the swap. Each
    /// leaves the hub's mic as it was: the live input, or no input when none was open. Seen
    /// failing with `MicSwap::give_back` leaving the replay in the Mic role: the hub held "replay
    /// of sing1.wav" after the single-channel refusal. chirp_voice, which is no Stage mode, gets
    /// as far as that refusal too: seen failing with replay_voice asking `policy::stage_mode` for
    /// its factory ("factory \"chirp_voice\" is not one of talkbox, match, voice, sing, robot, chirp,
    /// chirp_voice, weird, vocoder").
    #[tokio::test(flavor = "multi_thread")]
    async fn replay_voice_refusals_leave_the_mic_as_it_was() {
        let r = rig_with("replay-refuse", Some(vowel_fixture()), |c| c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false });
        let s = &r.server;
        let live = s.hub().input(Role::Mic).unwrap();
        let refused = |res: CallToolResult, why: &str| assert!(res.is_error == Some(true) && text(&res).contains(why), "{why}: {}", text(&res));
        refused(s.replay_voice(replay(json!({"file": "../../Cargo.toml", "factory": "sing"}))).await.unwrap(), "refused");
        refused(s.replay_voice(replay(json!({"file": "/etc/hosts.wav", "factory": "sing"}))).await.unwrap(), "refused");
        refused(s.replay_voice(replay(json!({"file": "sing1", "factory": "kazoo"}))).await.unwrap(), "not one of talkbox, match, voice, sing, robot, chirp, chirp_voice, weird, vocoder");
        refused(s.replay_voice(replay(json!({"file": "sing1"}))).await.unwrap(), "exactly one");
        let both = json!({"file": "sing1", "factory": "sing", "policy": policy::factory("talkbox", ps3300_core::settings::Singing::default()).unwrap()});
        refused(s.replay_voice(replay(both)).await.unwrap(), "exactly one");
        let own = json!({"file": "sing1", "policy": policy::factory("chirp", ps3300_core::settings::Singing::default()).unwrap()});
        refused(s.replay_voice(replay(own)).await.unwrap(), "multi-channel");
        refused(s.replay_voice(replay(json!({"file": "sing1", "factory": "sing", "sensitivity_db": 20}))).await.unwrap(), "outside");
        refused(s.replay_voice(replay(json!({"file": "sing1", "factory": "sing"}))).await.unwrap(), "multi-channel");
        // chirp_voice is no Stage mode, and replay_voice has it all the same: it is refused here for the note it plays.
        refused(s.replay_voice(replay(json!({"file": "sing1", "factory": "chirp_voice"}))).await.unwrap(), "multi-channel");
        assert!(mic_is(s, &live), "the live mic input is back: {:?}", s.hub().input(Role::Mic).map(|m| m.device.clone()));
        assert!(s.jobs().list().is_empty() && s.budget().takes_used == 0, "nothing started or charged");
        s.hub().close(Role::Mic);
        refused(s.replay_voice(replay(json!({"file": "sing1", "factory": "sing"}))).await.unwrap(), "multi-channel");
        assert!(s.hub().input(Role::Mic).is_none(), "no mic before, none after");
    }

    /// White noise from -0.2 to 0.2, its sample `i` for a `seed`.
    fn noise(seed: u64, i: u64) -> f32 {
        let mut x = (i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ seed.wrapping_mul(0xd1b5_4a32_d192_ed03);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        0.4 * ((x ^ (x >> 31)) as f64 / u64::MAX as f64 - 0.5) as f32
    }

    /// An input that hears [`noise`] of `seed` in real time until `stop`.
    fn noisy_input(device: &str, sr: u32, seed: u64, stop: &Arc<AtomicBool>) -> Arc<HubInput> {
        let (input, mut w) = HubInput::synthetic(device, 0, sr);
        let (flag, n) = (stop.clone(), u64::from(sr) / 100);
        let block = move |at: u64| (at..at + n).map(|i| noise(seed, i)).collect::<Vec<f32>>();
        w.push(&block(0));
        std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), n);
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * f64::from(sr)) as u64 + n {
                    w.push(&block(pushed));
                    pushed += n;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        input
    }

    /// A rig for a replay through Vocoder: settings of its own with one output, "Test Headphones",
    /// a synth input of noise at `sr`, and a recordings folder.
    fn words_rig(tag: &str, sr: u32) -> (Rig, Ps3300McpServer, Arc<crate::settings_tools::SettingsHome>, PathBuf) {
        let r = rig(tag, None);
        let recordings = r.dir.join("recordings");
        let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"));
        let home = {
            use crate::settings_tools::{Reach, SettingsHome, attach};
            let presets = r.dir.join("presets");
            let reach = Reach {
                hub: s.hub().clone(),
                open: Arc::new(|_, _| Err("no input opens in this test".into())),
                list: Arc::new(Vec::new),
                presets: Arc::new(move |_| presets.clone()),
            };
            let home = SettingsHome::load(r.dir.join("settings.json"), &Default::default(), reach);
            attach(s.engine(), home.clone());
            home
        };
        let stop = r.stop.clone();
        home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(Vec::new),
            open: Box::new(move |name, synth, voice, levels| {
                let o = ps3300_audio::call::CallOutput::synthetic(name, synth, voice, levels);
                let (played, stop) = (o.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        played.mark_callback();
                        std::thread::sleep(Duration::from_millis(5));
                    }
                });
                Ok(o)
            }),
            watch: true,
            installed: || false,
            default: || Some("Test Headphones".into()),
        }));
        s.hub().insert(Role::Synth, noisy_input("Test Synth", sr, 1, &r.stop));
        std::fs::create_dir_all(&recordings).unwrap();
        (r, s, home, recordings)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replay_preserves_microphone_alias_consent_for_save_wav() {
        let (_r, s, _home, recordings) = words_rig("mic-alias", 48_000);
        let (mic, _w) = HubInput::synthetic("Test Synth", 0, 48_000);
        s.hub().insert(Role::Mic, mic.clone());
        write_replay_fixture(&recordings.join("line.wav"), &[0.25; 3200], 16_000);
        let ask = replay(json!({"file": "line.wav", "factory": "voice", "save_wav": "alias.wav"}));
        let result = s.replay_voice(ask).await.unwrap();
        if result.is_error != Some(true) {
            let job = body(&result);
            let _ = ended_within(&s, job["job_id"].as_str().unwrap(), 10).await;
        }
        let saved = recordings.join("alias_synth.wav").exists();
        assert!(!saved && result.is_error == Some(true), "saved={saved}, error={:?}", result.is_error);
        assert!(text(&result).contains("microphone permission"));
        assert!(mic_is(&s, &mic));

        let plain = s.replay_voice(replay(json!({"file":"line.wav", "factory":"voice"}))).await.unwrap();
        let job = ended_within(&s, body(&plain)["job_id"].as_str().unwrap(), 10).await;
        assert_eq!(job["state"], "done", "no save requested");
        s.hub().agent_record_mic.set_from_window(true);
        for name in ["withdrawn", "approved"] {
            let ask = replay(json!({"file":"line.wav", "factory":"vocoder", "save_wav":format!("{name}.wav")}));
            let run = body(&s.replay_voice(ask).await.unwrap());
            if name == "withdrawn" {
                s.hub().agent_record_mic.set_from_window(false);
                s.hub().agent_record_mic.set_from_window(true);
            }
            let job = ended_within(&s, run["job_id"].as_str().unwrap(), 10).await;
            assert_eq!(job["state"], "done");
            for track in ["synth", "vocoder"] {
                let path = recordings.join(format!("{name}_{track}.wav"));
                if name == "withdrawn" {
                    assert!(!path.exists(), "a new grant must not revive a revoked recording");
                    assert!(job["result"]["content"]["replay"]["saved"]["error"].as_str().unwrap().contains("withdrawn"));
                } else {
                    assert_eq!(wav::file_source(&path), Source::Microphone);
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replay_preserves_microphone_alias_when_the_return_changes_after_admission() {
        let (r, s, _home, recordings) = words_rig("late-alias", 48_000);
        let (mic, _w) = HubInput::synthetic("Some interface", 0, 48_000);
        s.hub().insert(Role::Mic, mic);
        write_replay_fixture(&recordings.join("line.wav"), &[0.25; 3200], 16_000);
        let ask = replay(json!({"file":"line.wav", "factory":"voice", "save_wav":"late.wav"}));
        let run = body(&s.replay_voice(ask).await.unwrap());
        s.hub().insert(Role::Synth, noisy_input("Some interface", 48_000, 3, &r.stop));
        let job = ended_within(&s, run["job_id"].as_str().unwrap(), 10).await;
        let error = job["result"]["content"]["replay"]["saved"]["error"].as_str().unwrap();
        assert!(error.contains("microphone"), "{error}");
        assert!(!recordings.join("late_synth.wav").exists());
        assert!(!recordings.join("late_mic.wav").exists());
    }

    /// The saved files of a replay's report: the synth's, the voice's and the words, each with its
    /// rate.
    fn three_files(rep: &Value) -> [(Vec<f32>, u32); 3] {
        let files = rep["saved"]["files"].as_array().unwrap_or_else(|| panic!("{rep:#}"));
        ["synth", "replayed voice", VOCODER_STEM].map(|input| {
            let f = files.iter().find(|f| f["input"] == input).unwrap_or_else(|| panic!("no {input}: {rep:#}"));
            wav::read_mono(Path::new(f["saved_wav"].as_str().unwrap()), None).unwrap()
        })
    }

    /// The level from `from` to `to` seconds of `x`.
    fn rms(x: &[f32], sr: u32, from: f64, to: f64) -> f32 {
        let at = |s: f64| ((s * f64::from(sr)) as usize).min(x.len());
        let span = &x[at(from)..at(to)];
        (span.iter().map(|v| v * v).sum::<f32>() / span.len().max(1) as f32).sqrt()
    }

    /// However a Vocoder replay ends, its three files begin with the voice's first sample and are
    /// equally long, none longer than the run, and the words lie on the synth's sound to the
    /// millisecond, with the synth and the voice at rates of their own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replays_files_begin_together_and_are_equally_long_however_it_ends() {
        let (sr, vsr) = (96_000, 44_100);
        let (_r, s, _home, recordings) = words_rig("replay-lengths", sr);
        let line: Vec<f32> = (0..2 * u64::from(vsr)).map(|i| noise(2, i)).collect();
        write_replay_fixture(&recordings.join("line.wav"), &line, vsr);
        for end in ["whole", "cancelled", "panic"] {
            let asked = Instant::now();
            let v = body(&s.replay_voice(replay(json!({"file": "line.wav", "factory": "vocoder", "save_wav": format!("{end}.wav")}))).await.unwrap());
            let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
            if end != "whole" {
                running(&s).await;
                tokio::time::sleep(Duration::from_millis(1000)).await;
                if end == "cancelled" {
                    s.jobs().cancel(&id);
                }
                s.engine().panic_confirmed(Duration::from_secs(5)).unwrap();
            }
            let job = ended_within(&s, &id, 60).await;
            let most = asked.elapsed().as_secs_f64();
            assert_eq!(job["state"] == "done", end == "whole", "{job:#}");
            assert!(job["result"]["content"].get("note_trace").is_none());
            let [(synth, a), (voice, b), (words, c)] = three_files(&job["result"]["content"]["replay"]);
            assert_eq!((a, b, c), (sr, vsr, sr));
            let long = [(&synth, a), (&voice, b), (&words, c)].map(|(x, sr)| x.len() as f64 / f64::from(sr));
            assert!(long.iter().all(|l| (l - long[0]).abs() < 0.001 && *l < most && *l > 0.5), "{end}: {long:?} s of a run {most} s at most");
            assert!(end != "whole" || long[0] > 2.9, "{long:?}");
            assert_eq!(voice[..22_050], line[..22_050], "{end}: the voice's file begins with the voice");
            // Where the words and the synth agree best over 170 ms, up to 30 ms either way. The
            // voice's own noise goes through over 3 kHz and agrees with nothing in the synth.
            let (from, over) = (sr as usize / 5, sr as usize * 17 / 100);
            let at = |lag: i64| -> f32 { (from..from + over).map(|i| synth[i] * words[(i as i64 + lag) as usize]).sum() };
            let best = (-2880..=2880).max_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap();
            assert!(best.abs() < 96, "{end}: the words lie {best} samples after the synth");
        }
    }

    /// The microphone's role goes to another input half way through a replay, and then the synth's
    /// does: the first takes nothing from the words, the second is said in the result, and the
    /// files stay equally long. An output that stops playing the words before the end is named with
    /// that.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_input_changed_in_a_replay_costs_no_words_unsaid() {
        let sr = 48_000;
        let (r, s, home, recordings) = words_rig("replay-switch", sr);
        let line: Vec<f32> = (0..3 * u64::from(sr)).map(|i| noise(2, i)).collect();
        write_replay_fixture(&recordings.join("line.wav"), &line, sr);
        for role in [Role::Mic, Role::Synth] {
            let v = body(&s.replay_voice(replay(json!({"file": "line.wav", "factory": "vocoder", "save_wav": format!("{}.wav", role.name())}))).await.unwrap());
            let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
            running(&s).await;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            // The first replacement mic stays installed during the second run.
            // A same-channel replacement is a private return, tested separately.
            let device = if role == Role::Mic { "Another Input" } else { "Another Synth" };
            s.hub().insert(role, noisy_input(device, sr, 3, &r.stop));
            if role == Role::Mic {
                home.change(s.engine(), "a test", |s| s.hear_vocoder = false).unwrap();
            }
            let job = ended_within(&s, &id, 60).await;
            assert_eq!(job["state"], "done", "{job:#}");
            let rep = &job["result"]["content"]["replay"];
            let [(synth, _), (voice, _), (words, _)] = three_files(rep);
            assert!(voice.len().abs_diff(words.len()) <= 1 && synth.len() == words.len(), "{} {} {}", synth.len(), voice.len(), words.len());
            let [early, late, after] = [(0.3, 1.2), (2.3, 2.9), (3.3, 3.9)].map(|(a, b)| rms(&words, sr, a, b));
            let files = rep["saved"]["files"].as_array().unwrap();
            let synth_track = files.iter().find(|f| f["input"] == "synth").unwrap();
            let warning = files.iter().find(|f| f["input"] == VOCODER_STEM).unwrap()["warning"].as_str();
            assert!(late > 0.01 && after < late / 10.0, "{role:?}: {late} while the voice speaks and {after} after it");
            let said = rep["words"].as_str().unwrap();
            if role == Role::Mic {
                assert!(files.iter().all(|f| f["warning"].is_null()));
                assert_eq!(synth_track["input_health"]["same_stream"], true);
                assert!(early > 0.01 && warning.is_none(), "the words before the change: {early}, {warning:?}");
                assert!(rep["mic"].as_str().unwrap().contains("another mic input"), "{rep:#}");
                assert!(said.contains("Opened Test Headphones. No recent callback at the end. Local monitoring off"), "{said}");
            } else {
                assert_eq!(synth_track["input_health"]["same_stream"], false);
                assert!(synth_track["warning"].as_str().unwrap().contains("synth input changed"));
                assert!(early == 0.0 && warning.is_some_and(|w| w.contains("synth's audio input changed")), "{early}, {warning:?}");
            }
        }
    }

    /// No device can open in this test. Only a target can be promised at start.
    /// At finish distinguish stream opens from a recent callback.
    #[test]
    fn where_the_words_come_out_is_said_as_it_is() {
        let hear = |default: fn() -> Option<String>, picked: Option<&str>, on: bool| {
            let devices = CallDevices {
                list: Box::new(|| vec![ps3300_audio::call::OutputDevice { name: "Interface".into(), channels: 2 }]),
                open: Box::new(|_, _, _, _| Err("nothing opens in this test".into())),
                watch: false,
                installed: || false,
                default,
            };
            let picked = picked.map(String::from);
            Hear { output: Box::new(move || picked.clone()), ..Hear::plain(Arc::new(devices), on) }
        };
        let speakers: fn() -> Option<String> = || Some("Laptop Speakers".into());
        let call: fn() -> Option<String> = || Some("PS-3300 Call".into());
        for (hear, says) in [
            (hear(speakers, None, true), "Local target Laptop Speakers"),
            (hear(speakers, Some("Interface"), true), "Local target Interface"),
            (hear(speakers, Some("Scarlett"), true), "Local target Laptop Speakers (fallback from Scarlett)"),
            (hear(call, None, true), "No local target"),
            (hear(|| None, None, true), "No local target"),
            (hear(speakers, None, false), "hear_vocoder is off"),
        ] {
            let said = local_output_plan(&hear);
            assert!(said.contains(says), "{said}");
        }
        let two = ["Interface".to_string(), "Laptop Speakers".to_string()];
        for (said, says) in [
            (local_output_summary(&two, true, true), "Opened Interface, then Laptop Speakers. Recent callback at the end"),
            (local_output_summary(&two[..1], false, false), "Opened Interface. No recent callback at the end. Local monitoring off"),
            (local_output_summary(&two[..1], false, true), "Opened Interface. No recent callback at the end. Check the local output"),
            (local_output_summary(&[], false, false), "No local output opened. No recent callback at the end. Local monitoring off"),
        ] {
            assert!(said.ends_with(says), "{said}");
        }
    }

    /// Vocoder on a voice from the app's own recordings folder: the run saves a third file, which
    /// speaks while the voice does and is silent after it while the synth's sound goes on, and lies
    /// where the voice lies. The name asked for was taken by one file, so all three get the next
    /// one and that file keeps its bytes. The answer and the result say where the words come out
    /// and what the synth's own speakers play.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_vocoder_replay_keeps_its_words_and_replaces_nothing() {
        const SR: u32 = 48_000;
        let (_r, s, _home, recordings) = words_rig("replay-words", SR);
        let (ah, sr) = vowel_fixture();
        let line: Vec<f32> = ah.iter().cycle().take(sr as usize * 2).copied().collect();
        std::fs::create_dir_all(recordings.join("sessions/tuesday")).unwrap();
        write_replay_fixture(&recordings.join("sessions/tuesday/mic.wav"), &line, sr);
        std::fs::create_dir_all(recordings.join("takes")).unwrap();
        std::fs::write(recordings.join("takes/line_vocoder.wav"), b"a take kept before").unwrap();

        let ask = json!({"file": "sessions/tuesday/mic.wav", "factory": "vocoder", "save_wav": "takes/line.wav"});
        let v = body(&s.replay_voice(replay(ask)).await.unwrap());
        let said = v["replay"]["words"].as_str().unwrap_or_else(|| panic!("{v:#}"));
        assert!(said.contains("Local target Test Headphones") && said.contains(PLAIN_CHORD), "{said}");
        assert!(v["replay"]["save_wav"].as_str().is_some_and(|t| t.contains("line is taken") && t.contains("no file is replaced")), "{v:#}");
        let job = ended_within(&s, v["job_id"].as_str().unwrap(), 60).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let rep = &job["result"]["content"]["replay"];

        assert_eq!(std::fs::read(recordings.join("takes/line_vocoder.wav")).unwrap(), b"a take kept before");
        let mut names: Vec<String> = std::fs::read_dir(recordings.join("takes")).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["line-2_mic.wav", "line-2_synth.wav", "line-2_vocoder.wav", "line_vocoder.wav"], "{rep:#}");
        assert!(rep["saved"]["renamed"].as_str().is_some_and(|t| t.contains("line was taken") && t.contains("line-2")), "{rep:#}");
        let said = rep["words"].as_str().unwrap_or_else(|| panic!("{rep:#}"));
        assert!(said.contains("Opened Test Headphones. Recent callback at the end") && said.contains(PLAIN_CHORD) && said.contains("line-2_vocoder.wav"), "{said}");

        let [(synth, _), (voice, vsr), (words, wsr)] = three_files(rep);
        assert_eq!((words.len(), wsr), (synth.len(), SR));
        // The voice speaks for the files' first 2 s.
        let (speaking, after) = (rms(&words, SR, 0.8, 1.4), rms(&words, SR, 2.6, 2.95));
        assert!(speaking > 0.01 && after < speaking / 10.0, "the words read {speaking} while the voice speaks and {after} after it");
        let (sound, still) = (rms(&synth, SR, 0.8, 1.4), rms(&synth, SR, 2.6, 2.95));
        assert!(still > sound / 2.0, "the synth's file holds its sound throughout: {sound}, then {still}");
        // The last moment each is over a tenth of its speaking level.
        let stops = |x: &[f32], sr: u32| {
            let top = rms(x, sr, 0.8, 1.4);
            (1..290).rev().map(|k| f64::from(k) * 0.01).find(|&t| rms(x, sr, t, t + 0.01) > top / 10.0).unwrap()
        };
        let (a, b) = (stops(&voice, vsr), stops(&words, SR));
        assert!((a - b).abs() < 0.25, "the voice stops at {a} s and the words at {b} s");
    }

    /// save_wav's names are taken together or not at all, never over a file that is there, and a
    /// name no sound was written to is given back.
    #[test]
    fn the_names_of_one_save_are_taken_together() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let jail = SaveJail::new("save_wav", Some(dir.clone()), vec![]).require_extension("wav");
        let roles = save_roles(true);
        let save = SaveAs::new(&jail, " a.b/take.wav ", roles).unwrap();
        assert!(!save.taken(roles));
        let folder = dir.canonicalize().unwrap().join("a.b");
        let here = || {
            let mut n: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
            n.sort();
            n
        };
        let first = save.claim(roles).unwrap();
        assert_eq!((first.stem.as_str(), here().len()), ("take", 3));
        let second = save.claim(roles).unwrap();
        assert_eq!(second.stem, "take-2", "a run saving at the same moment");
        std::fs::write(save.path("take", "mic"), b"sound").unwrap();
        drop((first, second));
        assert_eq!(here(), ["take_mic.wav"], "the names not written to are given back");
        // The one there is the second asked for, so the first must be let go again.
        assert!(save.taken(roles));
        let third = save.claim(roles).unwrap();
        assert_eq!((third.stem.as_str(), here().contains(&"take_synth.wav".to_string())), ("take-2", false));
        assert_eq!(std::fs::read(save.path("take", "mic")).unwrap(), b"sound");
        assert!(SaveAs::new(&jail, "../out.wav", roles).is_err() && SaveAs::new(&jail, "take", roles).is_err());
        drop(third);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Run the actual readers beside fake app resources while the source corpus still exists.
    /// A damaged installation must not silently use a file from the build machine.
    #[test]
    fn bundled_voice_corpus_is_shared_by_replay_and_learning() {
        use crate::character_tools::source_file;
        use std::{fs, process::Command};

        let exe = std::env::current_exe().unwrap();
        if let Some(contents) = std::env::var_os("PS3300_TEST_CONTENTS") {
            let contents = PathBuf::from(contents);
            let recordings = contents.join("recordings");
            let jail = SaveJail::new("test", Some(recordings.clone()), vec![]).require_extension("wav");
            let take = contents.join("Resources/corpus/voice/sing1.wav");
            for result in [replay_file(&jail, "sing1"), source_file(&jail, "sing1")] {
                if take.exists() {
                    assert_eq!(result, Ok(take.canonicalize().unwrap()));
                } else {
                    assert!(result.unwrap_err().contains("corpus/voice) is unavailable"));
                }
            }
            let mine = recordings.join("mine.wav").canonicalize().unwrap();
            assert_eq!(replay_file(&jail, "mine"), Ok(mine.clone()));
            assert_eq!(source_file(&jail, "mine"), Ok(mine));
            return;
        }

        let root = std::env::temp_dir().join(format!("ps3300-corpus-{}", std::process::id()));
        let contents = root.join("Moved.app/Contents");
        let child = contents.join("MacOS").join(exe.file_name().unwrap());
        fs::create_dir_all(child.parent().unwrap()).unwrap();
        fs::copy(exe, &child).unwrap();
        fs::create_dir_all(contents.join("recordings")).unwrap();
        fs::write(contents.join("recordings/mine.wav"), b"recording").unwrap();
        for present in [false, true] {
            if present {
                fs::create_dir_all(contents.join("Resources/corpus/voice")).unwrap();
                fs::write(contents.join("Resources/corpus/voice/sing1.wav"), b"bundled").unwrap();
            }
            let result = Command::new(&child)
                .args(["--exact", "policy_tools::tests::bundled_voice_corpus_is_shared_by_replay_and_learning"])
                .env("PS3300_TEST_CONTENTS", &contents)
                .current_dir(&contents)
                .output().unwrap();
            assert!(result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"), "{result:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    /// A name reads the corpus first and the recordings folder next, and one in neither is refused
    /// naming both, with a line in the log.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replayed_name_is_looked_for_in_the_corpus_and_then_in_the_recordings() {
        let r = rig("replay-where", None);
        let recordings = r.dir.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        for name in ["sing1.wav", "mine.wav"] {
            wav::write_mono(&recordings.join(name), &[0.1; 480], 48_000).unwrap();
        }
        let jail = SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav");
        assert!(replay_file(&jail, "sing1").unwrap().starts_with(corpus_dir().unwrap().canonicalize().unwrap()), "the corpus take of that name");
        let mine = recordings.canonicalize().unwrap().join("mine.wav");
        assert_eq!(replay_file(&jail, "mine"), Ok(mine.clone()));
        assert_eq!(replay_file(&jail, &mine.display().to_string()), Ok(mine));
        assert!(replay_file(&jail, "../settings.json").is_err() && replay_file(&jail, "/etc/hosts.wav").is_err());
        let s = r.server.clone().with_capture_jail(jail);
        let (lines, _guard) = crate::test_log::capture();
        let no = s.replay_voice(replay(json!({"file": "nowhere", "factory": "vocoder"}))).await.unwrap();
        let folder = recordings.display().to_string();
        assert!(no.is_error == Some(true) && text(&no).contains(&folder) && text(&no).ends_with("Nothing was started"), "{}", text(&no));
        assert_eq!(lines.with(&["WARN", "replay_voice refused", "file=nowhere", &folder]).len(), 1, "{:?}", lines.all());
    }

    /// The short description, which is all a client reads before it calls, names every factory the
    /// tool runs.
    #[test]
    fn replay_voice_s_short_description_names_every_factory() {
        let tools = Ps3300McpServer::tool_definitions();
        let said = tools.iter().find(|t| t.name == "replay_voice").and_then(|t| t.description.as_deref()).unwrap();
        let words: Vec<&str> = said.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).collect();
        for name in policy::FACTORY {
            assert!(words.contains(&name), "{name} is not in: {said}");
        }
    }

    /// replay_voice's file is read as a reference WAV is, through `server::reference_wav`: one
    /// over its cap is refused before it is read, and one at the cap is read. The file is sing1b
    /// padded (sparse), so its header still says the take's length and, read unchecked, it reads
    /// as sing1b does. It sits outside corpus/voice, so `read_replay_wav` is called on its own:
    /// the jail in front of it (`replay_file`) has the refusals test. Seen failing with
    /// `read_replay_wav` reading the path unchecked: the padded file read as sing1b.
    #[test]
    fn a_replay_voice_file_over_the_cap_is_refused_before_it_is_read() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-voice-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let padded = dir.join("padded.wav");
        std::fs::copy(corpus_dir().unwrap().join("sing1b.wav"), &padded).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&padded).unwrap();
        file.set_len(crate::server::MAX_REFERENCE_WAV_BYTES + 1).unwrap();
        let over = read_replay_wav(&padded, |_, _| panic!("oversize WAV reached classification"));
        file.set_len(crate::server::MAX_REFERENCE_WAV_BYTES).unwrap();
        let at = read_replay_wav(&padded, |_, _| Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = over.expect_err("a file over the cap is refused");
        assert!(e.contains("bytes; a reference or voice WAV is at most") && e.contains("Nothing was read"), "{e}");
        let ((x, sr), (want, want_sr)) = (at.expect("a file at the cap is read"), corpus("sing1b"));
        assert!(sr == want_sr && x == want, "a file at the cap reads as sing1b does: {} samples at {sr} Hz", x.len());
    }
}
