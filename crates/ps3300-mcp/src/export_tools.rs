//! export_gesture: write a trajectory, as it would play, to a Standard MIDI File that
//! play_midi_file plays back with channel_routing. It sits on its own router (`export_router`),
//! joined to the main one in `server.rs`. It plays nothing and edits nothing.
//!
//! The trajectory is resolved against the live patch (the player's own sound while a policy runs,
//! which a gesture that plays puts back first) and run through `ps3300_midi::timeline`,
//! the worker's own parts on a simulated 10 ms clock: keyframes glided at 100 Hz, the speaker
//! saver, the CC scheduler's dedupe and per-tick budget, and the notes in the tick they fall in.
//! What that sends is written as a format 1 file (`ps3300_core::smf::write_format_1`):
//!
//! - track 0: the conductor, with the trajectory's name, the tempo and 4/4;
//! - tracks 1 to 3: LEFT, CENTER, RIGHT on MIDI channels 1 to 3, each panel's notes and its CC lane;
//! - track 4: MIXER on MIDI channel 1, the mixer CCs (no panel CC shares their numbers);
//! - track 5: ALL PANELS on MIDI channel 4, notes that play on every panel.
//!
//! Every lane the trajectory moves gets its starting value at 0 ms, so the file sets its own
//! start. Each CC is placed on the file's grid at or just before the 10 ms tick that sent it
//! (`smf::ms_to_tick`), so read back it falls in that tick. Each note is placed at the time the
//! trajectory asked for it (`Timeline::note_due_ms`), rounded to the nearest millisecond, not at
//! the simulated tick. The worker sends a trajectory's note at its own time and a playback's step
//! at its whole millisecond, each from a wake between its 10 ms ticks, so the file's note plays
//! as the file reads back: at most half a millisecond after the trajectory's own, and at most one
//! step of the file's grid and half a millisecond before it
//! (`a_note_due_between_whole_milliseconds_plays_where_the_file_reads_it`). A file holding the
//! simulated tick would move a note due a few microseconds after a tick by a whole tick.

use std::path::PathBuf;

use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::save_jail::{self, SaveJail};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::smf::{self, MAX_WRITE_BPM, MIN_WRITE_BPM, TrackOut};
use ps3300_core::trajectory::TrajectorySpec;
use ps3300_midi::sequencer::NoteMsg;
use ps3300_midi::timeline::{self, Event, Timeline};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock::unix_ms;
use crate::server::{Ps3300McpServer, fail, ok};

/// Zero-based MIDI channel of the ALL PANELS track: MIDI channel 4.
pub const ALL_PANELS_CHANNEL: u8 = 3;
const DEFAULT_BPM: f64 = 120.0;
/// Track names, in file order after the conductor.
pub const TRACK_NAMES: [&str; 5] = ["LEFT", "CENTER", "RIGHT", "MIXER", "ALL PANELS"];
const MIXER_TRACK: usize = 3;
const ALL_TRACK: usize = 4;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExportGestureParams {
    /// The trajectory to write, the same shape play_trajectory takes; voice_to_trajectory and voice_to_gesture
    /// return one. Its sparse keyframes start from the live patch, as they would if it played now.
    pub trajectory: TrajectorySpec,
    /// Tempo stored in the file, 20 to 300 BPM. Default 120. It sets bars and beats in a sequencer; every event
    /// keeps its time in seconds at any tempo.
    #[serde(default)]
    pub tempo_bpm: Option<f64>,
    /// Where to write the .mid. A relative path lands under exports/ in the app data directory
    /// (~/Library/Application Support/ps3300/exports on macOS); an absolute path must lie under it or under a
    /// directory listed in PS3300_SAVE_DIRS. Must end in .mid. Default <trajectory name>-<unix ms>.mid. A file
    /// already there is replaced.
    #[serde(default)]
    pub save_mid: Option<String>,
}

/// A file name from a trajectory name: letters, digits, '-' and '_', at most 40 characters.
fn file_stem(name: &str) -> String {
    let n: String = name.trim().chars().take(40).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if n.is_empty() { "gesture".into() } else { n }
}

/// What one exported track holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackCount {
    pub notes: usize,
    pub control_changes: usize,
}

/// A timeline as the five tracks after the conductor, with what each holds and how many notes were
/// still held when it ended (closed at its last event in the file).
pub fn tracks_from_timeline(t: &Timeline, start: &HardwarePatch) -> (Vec<TrackOut>, [TrackCount; 5], usize) {
    let mut tracks: Vec<TrackOut> = TRACK_NAMES.iter().map(|n| TrackOut { name: (*n).to_string(), events: Vec::new() }).collect();
    let mut counts = [TrackCount::default(); 5];
    let channel_of = |track: usize| match track {
        MIXER_TRACK => ps3300_core::cc::MIXER_CHANNEL,
        ALL_TRACK => ALL_PANELS_CHANNEL,
        p => p as u8,
    };
    let cc_track = |target: CcTarget| match target {
        CcTarget::Panel(p) => usize::from(p.min(2)),
        CcTarget::Mixer => MIXER_TRACK,
    };
    let note_track = |panel: Option<u8>| panel.map_or(ALL_TRACK, |p| usize::from(p.min(2)));

    // Each lane's start, where the trajectory did not already set it at 0 ms.
    let mut lanes: Vec<(CcTarget, u8)> = Vec::new();
    for &(_, e) in &t.events {
        if let Event::Cc { channel, cc, .. } = e
            && let Some(target) = HardwarePatch::route_incoming(channel, cc)
            && !lanes.contains(&(target, cc))
        {
            lanes.push((target, cc));
        }
    }
    for &(target, cc) in &lanes {
        let set_at_zero = t.events.iter().take_while(|e| e.0 == 0).any(|e| match e.1 {
            Event::Cc { channel, cc: c, .. } => c == cc && HardwarePatch::route_incoming(channel, c) == Some(target),
            Event::Note(_) => false,
        });
        if !set_at_zero {
            let k = cc_track(target);
            tracks[k].events.push((0, [0xB0 | channel_of(k), cc, start.get(target, cc)]));
            counts[k].control_changes += 1;
        }
    }

    let mut open: Vec<(Option<u8>, u8)> = Vec::new();
    let off = |tracks: &mut Vec<TrackOut>, at: u64, key: (Option<u8>, u8)| {
        let k = note_track(key.0);
        tracks[k].events.push((at, [0x80 | channel_of(k), key.1, 0]));
    };
    // A note goes in at the time it was due, not the simulated tick that sent it, rounded to the
    // nearest millisecond (a play_midi_file sequence holds whole milliseconds). The worker sends
    // the playback's note at the millisecond the file reads back and the trajectory's own at its
    // exact time: at 120 BPM, due 123.6, read back 124, the file's note 0.4 ms later; due 456.2,
    // read back 456, 0.2 ms earlier. Rounded down, the note due at 123.6 would play 0.6 ms early.
    let due: std::collections::HashMap<usize, u64> = t.note_due_ms.iter().map(|&(i, ms)| (i, ms.max(0.0).round() as u64)).collect();
    for (i, &(tick, e)) in t.events.iter().enumerate() {
        let at = due.get(&i).copied().unwrap_or(tick);
        match e {
            Event::Cc { channel, cc, value } => {
                let Some(target) = HardwarePatch::route_incoming(channel, cc) else { continue };
                let k = cc_track(target);
                tracks[k].events.push((at, [0xB0 | channel_of(k), cc, value]));
                counts[k].control_changes += 1;
            }
            Event::Note(NoteMsg::On { note, velocity, panel }) => {
                let k = note_track(panel);
                tracks[k].events.push((at, [0x90 | channel_of(k), note, velocity.max(1)]));
                counts[k].notes += 1;
                open.push((panel, note));
            }
            Event::Note(NoteMsg::Off { note, panel }) => {
                // An all-panel release ends every key on that note; a one-panel release ends that
                // panel's key. The runner sends no one-panel release for a note an all-panel key
                // holds (it silences only panels no held key covers), so the last arm is a fallback
                // that ends the all-panel key rather than leave it stuck.
                let ends: Vec<(Option<u8>, u8)> = match panel {
                    None => open.iter().copied().filter(|k| k.1 == note).collect(),
                    Some(p) if open.contains(&(Some(p), note)) => vec![(Some(p), note)],
                    Some(_) => open.iter().copied().filter(|k| *k == (None, note)).collect(),
                };
                for key in ends {
                    open.retain(|k| *k != key);
                    off(&mut tracks, at, key);
                }
            }
        }
    }
    let held_at_end = open.len();
    let end = t.last_ms();
    for key in std::mem::take(&mut open) {
        off(&mut tracks, end, key);
    }
    (tracks, counts, held_at_end)
}

/// The jail export_gesture writes through by default: `<data dir>/ps3300/exports` and
/// `PS3300_SAVE_DIRS`, `.mid` only.
pub fn exports_jail(root: Option<&std::path::Path>) -> SaveJail {
    SaveJail::with_env("save_mid", root.map(|d| d.join("exports"))).require_extension("mid")
}

#[tool_router(router = export_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// export_gesture's description in full, served under the guide's Tool details.
    pub(crate) const EXPORT_GESTURE_DETAILS: &str = "Write a trajectory (play_trajectory's shape, or what voice_to_trajectory and voice_to_gesture \
            return) to a Standard MIDI File, as it would play now: from the live patch, keyframes glided at 100 Hz, the \
            speaker saver, the CC scheduler's per-tick budget, and the notes. Format 1 at 960 ticks per quarter: track 1 \
            LEFT, 2 CENTER, 3 RIGHT on MIDI channels 1 to 3 (each panel's notes and its CC lane), 4 MIXER (mixer CCs on \
            channel 1), 5 ALL PANELS (notes for every panel on channel 4). Each moved lane starts with its value at 0 ms. \
            Saved under exports/ in the app data directory. play_midi_file with channel_routing true plays it back with \
            the same CCs, each at or just before the 10 ms tick that sent it, and each note at the time the trajectory \
            asked for it, rounded to the millisecond and to the file's grid (the trajectory's own playback sends it at \
            its exact time); at one instant it sends note-offs, then the CCs, then note-ons, where the trajectory sent \
            its notes before the CCs. Plays nothing and changes nothing; a file already at save_mid is replaced.";

    #[tool(
        description = "Write a trajectory (play_trajectory's shape, or what voice_to_trajectory and voice_to_gesture return) to \
            a Standard MIDI File, as it would play now: from the live patch, keyframes glided at 100 Hz, the speaker saver, the \
            CC budget and the notes. Format 1 at 960 ticks per quarter: tracks 1 to 3 the panels on channels 1 to 3, 4 the \
            mixer, 5 every panel's notes on channel 4. Saved under exports/ in the app data directory; play_midi_file with \
            channel_routing true plays it back. Plays nothing and changes nothing; a file at save_mid is replaced. Full \
            rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn export_gesture(&self, params: Parameters<ExportGestureParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("export_gesture");
        let p = params.0;
        match self.export(p) {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }
}

impl Ps3300McpServer {
    fn export(&self, p: ExportGestureParams) -> Result<Value, String> {
        let bpm = p.tempo_bpm.unwrap_or(DEFAULT_BPM);
        if !bpm.is_finite() || !(MIN_WRITE_BPM..=MAX_WRITE_BPM).contains(&bpm) {
            return Err(format!("tempo_bpm {bpm} is outside {MIN_WRITE_BPM} to {MAX_WRITE_BPM}. Nothing was written."));
        }
        let engine = self.engine();
        let (resolved, live, limiter) = engine
            .read(|s| {
                let from = s.stopped_patch();
                p.trajectory.resolve(&SemanticPatch::from_hardware(&from)).map(|r| (r, from, s.limiter))
            })
            .map_err(|e| format!("trajectory rejected: {e}. Nothing was written."))?;
        let requested = p.save_mid.clone().unwrap_or_else(|| format!("{}-{}.mid", file_stem(&resolved.name), unix_ms()));
        let path: PathBuf = self.export_jail().resolve(&requested).map_err(|e| format!("{e} Nothing was written."))?;
        let name = resolved.name.clone();
        let layout = engine.status().layout;
        let played = timeline::trajectory(resolved, live.clone(), limiter, &layout);
        let (tracks, counts, held_at_end) = tracks_from_timeline(&played, &live);
        let tempo_us = smf::tempo_us(bpm);
        let bytes = smf::write_format_1(&name, tempo_us, &tracks);
        save_jail::write_replacing(&path, &bytes).map_err(|e| format!("{}: {e}. Nothing was written.", path.display()))?;
        let summary: Vec<Value> = counts
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let channel = match i {
                    MIXER_TRACK => ps3300_core::cc::MIXER_CHANNEL,
                    ALL_TRACK => ALL_PANELS_CHANNEL,
                    p => p as u8,
                };
                json!({ "index": i + 1, "name": TRACK_NAMES[i], "midi_channel": channel + 1, "notes": c.notes, "control_changes": c.control_changes })
            })
            .collect();
        let mut v = json!({
            "path": path.display().to_string(),
            "bytes": bytes.len(),
            "name": name,
            "tempo_bpm": bpm,
            "ticks_per_quarter": smf::WRITE_PPQ,
            "duration_ms": played.last_ms(),
            "tracks": summary,
            "play_back": { "path": path.display().to_string(), "channel_routing": true },
            "note": "Nothing was played or changed. play_midi_file with channel_routing true sends each of these CCs and \
                notes at its time in the file, which holds each note at the time the trajectory asked for it, rounded to \
                the millisecond and to the file's grid (at one instant: note-offs, then CCs, then note-ons); from another \
                starting patch, lanes the trajectory never moves stay where they are.",
        });
        if held_at_end > 0 {
            v["held_at_end"] = json!(held_at_end);
            v["held_note"] = json!(
                "release_notes_at_end is false, so these notes were still held at the end; the file ends them at its last event."
            );
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{PlayMidiFileParams, TuningContext, build_midi_plan};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::safety::SafetyLimiter;
    use ps3300_midi::timeline::TICK_MS;
    use ps3300_core::trajectory::{NoteSequence, ResolvedTrajectory};
    use ps3300_midi::{Engine, EngineConfig, WireLayout};
    use std::collections::BTreeMap;
    use std::path::Path;

    const MULTI: WireLayout = WireLayout { global_channel: 0, multi_channel: true };

    /// Panel and all-panel notes (one of them 30 ms long), glides on three panels and the mixer,
    /// a switch flipped on one keyframe, and a stretch where all 36 temperament pots glide at once,
    /// so the scheduler's 35-per-tick budget carries CCs over to the next tick.
    pub(crate) fn busy_trajectory() -> TrajectorySpec {
        serde_json::from_value(json!({
            "name": "Round trip",
            "duration_ms": 1500,
            "keyframes": [
                {"time_norm": 0.0, "patch": {"panel_1": {"cutoff": 0.1}, "panel_2": {"peak": 0.0}, "mixer": {"ch3_volume": 0.3}},
                 "note_events": [{"notes": [48, 55], "velocity": 100, "action": "hold"}]},
                {"time_norm": 0.5, "easing": "ease_in_out_cubic",
                 "patch": {"panel_1": {"cutoff": 0.9}, "panel_2": {"peak": 0.6}, "panel_3": {"sg_waveform": "triangle"}}},
                {"time_norm": 0.74, "patch": {"all_panels": {"temperament_cents": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]}}},
                {"time_norm": 0.75, "patch": {"all_panels": {"temperament_cents": [90, -90, 80, -80, 70, -70, 60, -60, 50, -50, 40, -40]}}},
                {"time_norm": 1.0, "easing": "exponential_out",
                 "patch": {"panel_1": {"cutoff": 0.2}, "mixer": {"ch3_volume": 0.9}, "all_panels": {"fine_cents": 12.0}}}
            ],
            "audition_notes": [
                {"time_norm": 0.2, "notes": [72], "action": "hold", "panel": 3},
                {"time_norm": 0.37, "notes": [72], "action": "release", "panel": 3},
                {"time_norm": 0.4, "notes": [64], "velocity": 70, "action": "hold", "panel": 1},
                {"time_norm": 0.3, "notes": [67], "action": "hold", "panel": 2},
                {"time_norm": 0.32, "notes": [67], "action": "release", "panel": 2},
                {"time_norm": 0.61, "notes": [55], "action": "release"}
            ]
        }))
        .unwrap()
    }

    /// Wire messages per tick, each tick's sorted. The trajectory sends a tick's notes before its
    /// CCs and the replay sends new notes after them, so the order is checked on its own
    /// (`assert_replay_order`).
    fn by_tick(t: &Timeline) -> BTreeMap<u64, Vec<[u8; 3]>> {
        t.wire(&MULTI)
            .into_iter()
            .map(|(at, mut m)| {
                m.sort_unstable();
                (at, m)
            })
            .collect()
    }

    /// The order inside each tick of a replay, as the worker sends it: the CCs in the order the
    /// trajectory sent them, the note-offs of keys already sounding before them, and every
    /// note-on after them.
    fn assert_replay_order(played: &Timeline, replayed: &Timeline, bpm: f64) {
        let is_cc = |m: &[u8; 3]| m[0] & 0xF0 == 0xB0;
        let ccs = |t: &Timeline| -> BTreeMap<u64, Vec<[u8; 3]>> {
            t.wire(&MULTI)
                .into_iter()
                .map(|(at, m)| (at, m.into_iter().filter(is_cc).collect::<Vec<_>>()))
                .filter(|(_, m)| !m.is_empty())
                .collect()
        };
        assert_eq!(ccs(replayed), ccs(played), "{bpm} BPM: the CCs inside a tick go out in the trajectory's order");
        for (at, msgs) in replayed.wire(&MULTI) {
            let (Some(first_cc), Some(last_cc)) = (msgs.iter().position(is_cc), msgs.iter().rposition(is_cc)) else { continue };
            for (i, m) in msgs.iter().enumerate() {
                let started_here = msgs[..i].iter().any(|x| x[0] & 0xF0 == 0x90 && x[0] & 0x0F == m[0] & 0x0F && x[1] == m[1]);
                match m[0] & 0xF0 {
                    0x80 if !started_here => assert!(i < first_cc, "{bpm} BPM, {at} ms: a release after the CCs: {msgs:?}"),
                    0x90 => assert!(i > last_cc, "{bpm} BPM, {at} ms: a note-on before the CCs: {msgs:?}"),
                    _ => {}
                }
            }
        }
    }

    fn channel_routing(path: &str) -> PlayMidiFileParams {
        serde_json::from_value(json!({ "path": path, "channel_routing": true })).unwrap()
    }

    /// Each key's note messages, (channel, note) to its (tick, on) in order.
    fn notes_by_key(t: &Timeline) -> BTreeMap<(u8, u8), Vec<(u64, bool)>> {
        let mut out: BTreeMap<(u8, u8), Vec<(u64, bool)>> = BTreeMap::new();
        for (at, msgs) in t.wire(&MULTI) {
            for m in msgs.into_iter().filter(|m| matches!(m[0] & 0xF0, 0x80 | 0x90)) {
                out.entry((m[0] & 0x0F, m[1])).or_default().push((at, m[0] & 0xF0 == 0x90 && m[2] > 0));
            }
        }
        out
    }

    /// Plays `spec` from the default patch, writes it, reads it back with channel_routing at five
    /// tempos and checks the replay: every tick's CCs match; each key gets the same note messages
    /// in the same order, each on the tick the trajectory sent it or the one before. The file holds
    /// a note at the time it was due, and the simulated trajectory sends it on the first tick at or
    /// after that time, so a note due a hair after a tick (or read back up to one grid step early)
    /// plays one tick before the simulation sent it. Returns what played and the tracks' counts.
    fn assert_round_trip(spec: TrajectorySpec) -> (Timeline, [TrackCount; 5]) {
        let live = HardwarePatch::default();
        let name = spec.name.clone();
        let traj = spec.resolve(&SemanticPatch::from_hardware(&live)).unwrap();
        let played = timeline::trajectory(traj, live.clone(), SafetyLimiter::default(), &MULTI);
        let is_cc = |m: &[u8; 3]| m[0] & 0xF0 == 0xB0;
        let cc_ticks = |t: &Timeline| -> BTreeMap<u64, Vec<[u8; 3]>> {
            by_tick(t).into_iter().map(|(at, m)| (at, m.into_iter().filter(is_cc).collect::<Vec<_>>())).filter(|(_, m)| !m.is_empty()).collect()
        };
        let want = cc_ticks(&played);
        let want_notes = notes_by_key(&played);
        let (tracks, counts, held) = tracks_from_timeline(&played, &live);
        assert_eq!(held, 0);
        for bpm in [20.0, 37.0, 97.0, 120.0, 300.0] {
            let bytes = smf::write_format_1(&name, smf::tempo_us(bpm), &tracks);
            let file = smf::parse(&bytes).unwrap();
            let plan = build_midi_plan(&file, &name, &channel_routing("unused.mid"), &TuningContext::default()).unwrap();
            let replayed = timeline::sequence(plan.sequence, live.clone(), SafetyLimiter::default(), &MULTI);
            assert_eq!(cc_ticks(&replayed), want, "{bpm} BPM: the CCs go out on the same ticks");
            let got_notes = notes_by_key(&replayed);
            assert_eq!(got_notes.keys().collect::<Vec<_>>(), want_notes.keys().collect::<Vec<_>>(), "{bpm} BPM");
            for (key, want) in &want_notes {
                let got = &got_notes[key];
                assert_eq!(got.iter().map(|g| g.1).collect::<Vec<_>>(), want.iter().map(|w| w.1).collect::<Vec<_>>(), "{bpm} BPM, {key:?}");
                for (g, w) in got.iter().zip(want) {
                    assert!(g.0 == w.0 || g.0 + 10 == w.0, "{bpm} BPM, {key:?}: sent at {} ms, the trajectory at {} ms", g.0, w.0);
                }
            }
            assert_replay_order(&played, &replayed, bpm);
            assert_eq!(replayed.end_patch, played.end_patch, "{bpm} BPM");
        }
        (played, counts)
    }

    /// One-panel releases of notes an all-panel key holds: the trajectory sends nothing for them,
    /// so the file has nothing to end on one panel, and the replay matches.
    #[test]
    fn an_all_panel_chord_released_on_one_panel_plays_back_the_same() {
        let spec: TrajectorySpec = serde_json::from_value(json!({
            "name": "All then one",
            "duration_ms": 1000,
            "keyframes": [
                {"time_norm": 0.0, "patch": {"panel_1": {"cutoff": 0.2}}, "note_events": [{"notes": [60, 64], "action": "hold"}]},
                {"time_norm": 1.0, "patch": {"panel_1": {"cutoff": 0.8}}}
            ],
            "audition_notes": [
                {"time_norm": 0.1, "notes": [64], "action": "hold", "panel": 2},
                {"time_norm": 0.3, "notes": [60], "action": "release", "panel": 1},
                {"time_norm": 0.4, "notes": [64], "action": "release", "panel": 2},
                {"time_norm": 0.5, "notes": [], "action": "release_all", "panel": 3},
                {"time_norm": 0.7, "notes": [60, 64], "action": "release"}
            ]
        }))
        .unwrap();
        let (played, counts) = assert_round_trip(spec);
        assert_eq!(counts.iter().map(|c| c.notes).collect::<Vec<_>>(), [0, 1, 0, 0, 2]);
        let notes_at = |ms: u64| played.events.iter().filter(|e| e.0 == ms && matches!(e.1, Event::Note(_))).count();
        assert_eq!((notes_at(300), notes_at(400), notes_at(500)), (0, 0, 0), "the all-panel key still sounds on those panels");
        assert_eq!(notes_at(700), 2, "the release without a panel ends 60 and 64 everywhere");
    }

    #[test]
    fn a_trajectory_written_and_read_back_sends_the_same_ccs_and_each_note_within_a_tick() {
        assert_round_trip(berlin());
        let (played, counts) = assert_round_trip(busy_trajectory());
        let spilled = by_tick(&played).values().filter(|m| m.iter().filter(|x| x[0] & 0xF0 == 0xB0).count() == 35).count();
        assert!(spilled > 0, "the temperament glide fills the CC budget on some ticks");
        assert_eq!(counts.iter().map(|c| c.notes).collect::<Vec<_>>(), [1, 1, 1, 0, 2]);
        assert_eq!(TICK_MS, 10);
    }

    #[test]
    fn every_note_read_back_starts_and_ends_in_the_tick_it_was_written_for() {
        // Notes on and off on every 10 ms tick, at tempos whose grid does not divide 10 ms. A note
        // fires on the first tick at or after its time, so a time of (t - 10, t] fires at t.
        let fires_at = |ms: u64| ms.div_ceil(TICK_MS) * TICK_MS;
        for bpm in [20.0, 37.0, 97.0] {
            for on in (0..=500u64).step_by(10) {
                let events: Vec<(u64, [u8; 3])> = (1..=20u64)
                    .flat_map(|k| {
                        let key = 47 + k as u8;
                        [(on, [0x90, key, 100]), (on + 10 * k, [0x80, key, 0])]
                    })
                    .collect();
                let bytes = smf::write_format_1("grid", smf::tempo_us(bpm), &[TrackOut { name: "LEFT".into(), events }]);
                let plan = build_midi_plan(&smf::parse(&bytes).unwrap(), "grid", &channel_routing("unused.mid"), &TuningContext::default())
                    .unwrap();
                for n in &plan.sequence.notes {
                    let k = u64::from(n.note - 47);
                    assert_eq!(fires_at(n.start_ms), on, "{bpm} BPM: note-on at {on} ms read back at {}", n.start_ms);
                    let off = n.start_ms + n.hold_ms;
                    assert_eq!(fires_at(off), on + 10 * k, "{bpm} BPM: note-off at {} ms read back at {off}", on + 10 * k);
                }
            }
        }
    }

    #[test]
    fn every_moved_lane_starts_with_its_value_and_held_notes_end_with_the_file() {
        let mut live = HardwarePatch::default();
        live.set(CcTarget::Panel(1), ps3300_core::cc::panel::DLPF_PEAK, 50);
        let mut spec = busy_trajectory();
        spec.release_notes_at_end = false;
        // Without the keyframe at 0 the glide starts from the live patch, so PEAK first moves after 0 ms.
        spec.keyframes.remove(0);
        let traj = spec.resolve(&SemanticPatch::from_hardware(&live)).unwrap();
        let played = timeline::trajectory(traj, live.clone(), SafetyLimiter::default(), &MULTI);
        let (tracks, _, held) = tracks_from_timeline(&played, &live);
        assert_eq!(held, 1, "panel 1's 64 is still held: the all-panel chord was in the removed keyframe");
        let center = &tracks[1].events;
        assert_eq!(center[0], (0, [0xB1, ps3300_core::cc::panel::DLPF_PEAK, 50]), "CENTER's PEAK lane starts where the live patch had it");
        let left = &tracks[0].events;
        let last = played.last_ms();
        assert!(left.contains(&(last, [0x80, 64, 0])), "the held note ends at the file's last event: {left:?}");
    }

    /// The factory Berlin ostinato (preset 59): a note every 125 ms over 9 s, its times written
    /// to six decimals of the length, so some fall a few microseconds after a 10 ms tick
    /// (0.055556 of 9000 ms is 500.004 ms) and some just before one (0.083333 is 749.997 ms).
    fn berlin() -> TrajectorySpec {
        let doc: Value = serde_json::from_str(include_str!("../../ps3300-core/src/genre/berlin_opening_filter_ostinato.json")).unwrap();
        serde_json::from_value(doc["trajectory"].clone()).unwrap()
    }

    /// `spec` from the default patch: the trajectory, what export_gesture writes for it at `bpm`,
    /// read back as play_midi_file with channel_routing plays it.
    fn exported(spec: &TrajectorySpec, bpm: f64) -> (ResolvedTrajectory, Timeline, NoteSequence) {
        let live = HardwarePatch::default();
        let traj = spec.resolve(&SemanticPatch::from_hardware(&live)).unwrap();
        let played = timeline::trajectory(traj.clone(), live.clone(), SafetyLimiter::default(), &MULTI);
        let (tracks, _, _) = tracks_from_timeline(&played, &live);
        let bytes = smf::write_format_1(&spec.name, smf::tempo_us(bpm), &tracks);
        let plan = build_midi_plan(&smf::parse(&bytes).unwrap(), &spec.name, &channel_routing("unused.mid"), &TuningContext::default()).unwrap();
        (traj, played, plan.sequence)
    }

    /// Each note goes into the file at the time the trajectory asked for it, read back no more
    /// than half a millisecond later (the rounding) and at most one grid step and half a
    /// millisecond earlier. Written at the simulated tick instead, the
    /// first note (500.004 ms) went in at 510 ms: every later note then played 10 ms early
    /// relative to it, the shift the 2026-12-10 synth check measured (8 ms at the median).
    #[test]
    fn berlin_notes_go_into_the_file_at_their_due_time() {
        let spec = berlin();
        for bpm in [20.0, 97.0, 120.0] {
            let (_, played, seq) = exported(&spec, bpm);
            let step_ms = f64::from(smf::tempo_us(bpm)) / f64::from(smf::WRITE_PPQ) / 1000.0;
            let due: Vec<f64> = played
                .note_due_ms
                .iter()
                .filter(|&&(i, _)| matches!(played.events[i].1, Event::Note(NoteMsg::On { .. })))
                .map(|&(_, d)| d)
                .collect();
            let starts: Vec<u64> = seq.notes.iter().map(|n| n.start_ms).collect();
            assert_eq!(starts.len(), due.len(), "{bpm} BPM");
            assert_eq!(starts.len(), 64, "the ostinato's 64 notes");
            for (s, d) in starts.iter().zip(&due) {
                let s = *s as f64;
                assert!(s <= d + 0.5 && s >= d - step_ms - 0.5, "{bpm} BPM: a note due at {d:.3} ms is read back at {s} ms");
            }
        }
    }

    /// A player as the worker plays it: what is next due, and what a tick at an instant sends.
    trait Wakes {
        fn due(&self) -> Option<std::time::Instant>;
        fn notes_at(&mut self, now: std::time::Instant) -> Vec<NoteMsg>;
    }

    impl Wakes for ps3300_midi::runner::TrajectoryRunner {
        fn due(&self) -> Option<std::time::Instant> {
            self.next_due()
        }
        fn notes_at(&mut self, now: std::time::Instant) -> Vec<NoteMsg> {
            self.tick(now).notes
        }
    }

    impl Wakes for ps3300_midi::sequencer::SequencePlayer {
        fn due(&self) -> Option<std::time::Instant> {
            self.next_due()
        }
        fn notes_at(&mut self, now: std::time::Instant) -> Vec<NoteMsg> {
            self.tick(now).notes
        }
    }

    /// Each note-on `p` sends, as (time from `t0`, key, panel), woken as the worker wakes it: a grid
    /// tick every 10 ms from `phase`, and between ticks a wake at the player's next due instant
    /// (`Worker::next_deadline`). A due instant no later than the last wake waits for the grid.
    fn note_ons_as_the_worker_wakes(
        p: &mut impl Wakes,
        t0: std::time::Instant,
        phase: std::time::Duration,
        until: std::time::Duration,
    ) -> Vec<(std::time::Duration, u8, Option<u8>)> {
        let mut grid = t0 + phase;
        let mut last: Option<std::time::Instant> = None;
        let mut out = Vec::new();
        while grid <= t0 + until {
            let now = p.due().filter(|&d| last.is_none_or(|l| d > l) && d < grid).unwrap_or(grid);
            for m in p.notes_at(now) {
                if let NoteMsg::On { note, panel, .. } = m {
                    out.push((now - t0, note, panel));
                }
            }
            if now == grid {
                grid += std::time::Duration::from_millis(TICK_MS);
            }
            last = Some(now);
        }
        out
    }

    /// The trajectory runner and the sequence player, woken as the worker wakes them, send each
    /// note-on of the Berlin ostinato and of its exported file where the file reads it back: the
    /// file's note at most half a millisecond after the trajectory's and at most one step of the
    /// file's grid and half a millisecond before it, at every tick phase, and the trajectory's at
    /// the same instants whatever the phase. Seen failing with SequencePlayer::next_due naming the
    /// first step whatever had played: the file's notes waited for the 10 ms ticks.
    #[test]
    fn the_file_and_the_trajectory_send_each_note_on_where_the_file_reads_it() {
        use ps3300_midi::runner::TrajectoryRunner;
        use ps3300_midi::sequencer::SequencePlayer;
        use std::time::{Duration, Instant};
        let (traj, _, seq) = exported(&berlin(), 120.0);
        let step = Duration::from_nanos(u64::from(smf::tempo_us(120.0)) * 1000 / u64::from(smf::WRITE_PPQ));
        let half = Duration::from_micros(500);
        let until = Duration::from_millis(traj.duration_ms + 100);
        let mut first: Option<Vec<(Duration, u8, Option<u8>)>> = None;
        for phase_us in [0u64, 500, 2_500, 7_500, 9_500] {
            let t0 = Instant::now();
            let phase = Duration::from_micros(phase_us);
            let by_runner = note_ons_as_the_worker_wakes(&mut TrajectoryRunner::new(traj.clone(), t0), t0, phase, until);
            let by_player = note_ons_as_the_worker_wakes(&mut SequencePlayer::new(seq.clone(), t0), t0, phase, until);
            assert_eq!(by_runner.len(), 64, "the ostinato's 64 notes");
            let keys = |v: &[(Duration, u8, Option<u8>)]| v.iter().map(|n| (n.1, n.2)).collect::<Vec<_>>();
            assert_eq!(keys(&by_player), keys(&by_runner), "phase {phase_us} us");
            for (p, r) in by_player.iter().zip(&by_runner) {
                assert!(p.0 <= r.0 + half && p.0 + step + half >= r.0, "phase {phase_us} us: key {} from the file at {:?}, the trajectory's at {:?}", p.1, p.0, r.0);
            }
            match &first {
                None => first = Some(by_runner),
                Some(f) => assert_eq!(&by_runner, f, "phase {phase_us} us: the trajectory's notes do not follow the grid"),
            }
        }
    }

    /// A note due between two whole milliseconds. At 120 BPM a note due at 123.6 ms reads back at
    /// 124 and one due at 456.2 at 456, the nearest millisecond. Woken as the worker wakes them,
    /// the file's playback sends them at 124 and 456 ms and the trajectory's own at 123.6 and
    /// 456.2, at each of 100 tick phases: 0.4 ms later and 0.2 ms earlier, never a tick off. Seen
    /// failing with TrajectoryRunner::next_due naming only the run's end: the trajectory's notes
    /// waited for the ticks, at 130 and 460 ms.
    #[test]
    fn a_note_due_between_whole_milliseconds_plays_where_the_file_reads_it() {
        use ps3300_midi::runner::TrajectoryRunner;
        use ps3300_midi::sequencer::SequencePlayer;
        use std::time::{Duration, Instant};
        let spec: TrajectorySpec = serde_json::from_value(json!({
            "name": "Between",
            "duration_ms": 1000,
            "keyframes": [
                {"time_norm": 0.0, "patch": {"panel_1": {"cutoff": 0.3}}},
                {"time_norm": 1.0, "patch": {"panel_1": {"cutoff": 0.6}}}
            ],
            "audition_notes": [
                {"time_norm": 0.1236, "notes": [60], "action": "hold", "panel": 1},
                {"time_norm": 0.4562, "notes": [64], "action": "hold", "panel": 2}
            ]
        }))
        .unwrap();
        let (traj, _, seq) = exported(&spec, 120.0);
        let starts: Vec<u64> = seq.notes.iter().map(|n| n.start_ms).collect();
        assert_eq!(starts, vec![124, 456], "the nearest millisecond");
        let until = Duration::from_millis(600);
        let near = |got: Duration, want_us: u64| got.as_nanos().abs_diff(u128::from(want_us) * 1000) <= 1_000;
        for phase_us in (0..10_000).step_by(100) {
            let t0 = Instant::now();
            let phase = Duration::from_micros(phase_us);
            let file: Vec<Duration> =
                note_ons_as_the_worker_wakes(&mut SequencePlayer::new(seq.clone(), t0), t0, phase, until).into_iter().map(|n| n.0).collect();
            let own: Vec<Duration> =
                note_ons_as_the_worker_wakes(&mut TrajectoryRunner::new(traj.clone(), t0), t0, phase, until).into_iter().map(|n| n.0).collect();
            assert_eq!(file, [Duration::from_millis(124), Duration::from_millis(456)], "phase {phase_us} us: the file's notes");
            assert!(own.len() == 2 && near(own[0], 123_600) && near(own[1], 456_200), "phase {phase_us} us: the trajectory's notes at {own:?}");
        }
    }

    fn server(dir: &Path) -> Ps3300McpServer {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let jail = SaveJail::new("save_mid", Some(dir.join("exports")), vec![]).require_extension("mid");
        Ps3300McpServer::new(None, engine, PresetLibrary::new(dir.join("presets"))).with_export_jail(jail)
    }

    fn params(v: Value) -> ExportGestureParams {
        let mut p = json!({ "trajectory": serde_json::to_value(busy_trajectory()).unwrap() });
        for (k, x) in v.as_object().unwrap() {
            p[k] = x.clone();
        }
        serde_json::from_value(p).unwrap()
    }

    /// A gesture that plays ends the run under it first, so it starts from the player's own sound. So do
    /// the file of it and its dry run, while the run has LEFT's CUT OFF somewhere else.
    #[test]
    fn an_export_in_a_run_starts_from_the_players_own_sound() {
        use ps3300_core::cc::{mixer, panel};
        const CUTOFF: (CcTarget, u8) = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let dir = ps3300_core::test_dir::fresh("export-in-a-run");
        let s = server(&dir);
        s.engine().write(|st| st.edit("mine", |hw| hw.set(CUTOFF.0, CUTOFF.1, 70)));
        let opens = json!({"name": "Opens late", "duration_ms": 400, "keyframes": [{"time_norm": 0.0, "note_events": []}, {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 0.9}}}]});
        let export = |to: &str| {
            let v = s.export(serde_json::from_value(json!({"trajectory": opens, "save_mid": to})).unwrap()).unwrap();
            std::fs::read(v["path"].as_str().unwrap()).unwrap()
        };
        let spec: TrajectorySpec = serde_json::from_value(opens.clone()).unwrap();
        let dry_run = || s.trajectory_dry_run(&spec, ps3300_midi::fine_stream::Resolution::Cc).unwrap();
        let (file, dry) = (export("alone.mid"), dry_run());
        s.engine().write(|st| {
            st.begin_run();
            // Where the gesture is to end: from there it would move nothing.
            st.set_run_ccs(&[(CUTOFF.0, CUTOFF.1, 114), (CcTarget::Mixer, mixer::CH1_VOLUME, 5)]);
        });
        let (in_a_run, dry_in_a_run) = (export("in-a-run.mid"), dry_run());
        s.engine().shutdown();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!([in_a_run == file, dry_in_a_run == dry], [true; 2], "the file and the dry run");
    }

    #[test]
    fn export_writes_inside_its_jail_and_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("ps3300-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = server(&dir);
        let before = s.engine().live_patch();
        let v = s.export(params(json!({ "save_mid": "takes/round.mid", "tempo_bpm": 97 }))).unwrap();
        let path = PathBuf::from(v["path"].as_str().unwrap());
        assert!(path.starts_with(dir.join("exports").canonicalize().unwrap()), "{path:?}");
        let file = smf::parse(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(file.tracks.len(), 6);
        assert_eq!(file.tempo_map, vec![(0.0, smf::tempo_us(97.0))]);
        assert_eq!(v["tracks"][4]["midi_channel"], 4);
        assert_eq!(v["play_back"]["channel_routing"], true);
        assert_eq!(s.engine().live_patch(), before, "an export plays and edits nothing");
        assert!(!s.engine().read(|st| st.history.can_undo()));
        let named = s.export(params(json!({}))).unwrap();
        assert!(named["path"].as_str().unwrap().contains("Round-trip-"), "{named}");
        for (bad, why) in [
            (json!({ "tempo_bpm": 10 }), "outside 20 to 300"),
            (json!({ "save_mid": "../up.mid" }), "\"..\""),
            (json!({ "save_mid": "take.wav" }), ".mid"),
            (json!({ "save_mid": "/etc/x.mid" }), "outside"),
        ] {
            let err = s.export(params(bad.clone())).unwrap_err();
            assert!(err.contains(why) && err.contains("Nothing was written"), "{bad}: {err}");
        }
        let mut empty = params(json!({}));
        empty.trajectory.keyframes.clear();
        assert!(s.export(empty).unwrap_err().contains("trajectory rejected"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
