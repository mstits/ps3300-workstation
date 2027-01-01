//! Who is driving the synth. Besides the person at the keys there are two
//! drivers: this window and MCP agents. The window records the runs it starts
//! itself (trajectories and key clicks); every other run in the engine status
//! came from an agent, because the MCP server is the only other caller.

use ps3300_core::cc::PITCH_CLASS_NAMES;
use ps3300_mcp::RECORDING_TOOLS;
use ps3300_midi::EngineStatus;

use super::format_progress;

/// A tool call this recent still counts as an agent session in progress.
pub const AGENT_RECENT_MS: u64 = 10_000;
/// How long a measurement counts as running after its last note ends. It
/// covers the longest gap between notes (5 s) so the strip does not flicker.
const MEASURE_TAIL_MS: u64 = 5_500;
pub const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    MidiFile,
    Measuring,
    Trajectory,
    Audition,
    /// No job running, but a tool call landed recently.
    Recent,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentActivity {
    pub kind: Kind,
    /// What the strip says, in words.
    pub text: String,
    /// The tool and session names behind it, for the strip's tooltip; empty when there are none.
    pub detail: String,
    pub progress: Option<f32>,
    /// The agent is sounding notes or rewriting the patch right now.
    pub holds_synth: bool,
    /// Panels the agent is playing (LEFT, CENTER, RIGHT).
    pub panels: [bool; 3],
}

/// Runs this window started; everything else came from an agent.
#[derive(Debug, Default, Clone, Copy)]
pub struct OwnRuns {
    pub trajectory_started_ms: Option<u64>,
    pub audition_started_ms: Option<u64>,
}

/// Counts the agent's auditions since its last tool call, which numbers the
/// notes of a measurement.
#[derive(Debug, Default, Clone, Copy)]
pub struct AgentNotes {
    tool_ms: u64,
    last_started_ms: u64,
    pub count: u32,
}

impl AgentNotes {
    #[cfg(test)]
    pub fn preset(tool_ms: u64, last_started_ms: u64, count: u32) -> Self {
        Self { tool_ms, last_started_ms, count }
    }

    pub fn observe(&mut self, status: &EngineStatus, own: &OwnRuns, last_tool_ms: u64) {
        if last_tool_ms != self.tool_ms {
            *self = AgentNotes { tool_ms: last_tool_ms, ..Default::default() };
        }
        if let Some(a) = &status.audition
            && Some(a.started_ms) != own.audition_started_ms
            && a.started_ms >= last_tool_ms
            && a.started_ms != self.last_started_ms
        {
            self.last_started_ms = a.started_ms;
            self.count += 1;
        }
    }
}

/// Who a lit key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Agent,
    Window,
}

pub fn note_name(n: u8) -> String {
    format!("{}{}", PITCH_CLASS_NAMES[usize::from(n % 12)], i32::from(n / 12) - 1)
}

fn panel_text(panel: Option<u8>) -> String {
    match panel {
        Some(p) => format!("on {}", PANEL_NAMES[usize::from(p.min(2))]),
        None => "on all panels".into(),
    }
}

fn panel_mask(panel: Option<u8>) -> [bool; 3] {
    match panel {
        Some(p) => {
            let mut m = [false; 3];
            m[usize::from(p.min(2))] = true;
            m
        }
        None => [true; 3],
    }
}

fn clock(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60_000, (ms % 60_000) / 1000)
}

/// What a recording tool is doing, in words for the strip; a tool not named here reads as its
/// name with spaces.
fn recording_task(tool: &str) -> String {
    match tool {
        "measure" => "measuring".into(),
        "compare_gesture" => "comparing a gesture".into(),
        "calibrate_tuning" => "checking the tuning".into(),
        "explore_modulation" => "exploring a modulation".into(),
        "verify_cords" => "checking the cords".into(),
        "search_patch" => "searching for a sound".into(),
        "hold_beating_drone" => "holding a beating drone".into(),
        "explore_region" => "exploring a sound region".into(),
        "replay_session" => "replaying a session".into(),
        other => other.replace('_', " "),
    }
}

/// The instruction every recording line starts with: the strip is clipped to its bar, so it
/// comes before anything whose length has no bound.
const HANDS_OFF: &str = "Recording: hands off";

/// What the strip at the top of the HUD says, or `None` when no agent has
/// touched the synth for `AGENT_RECENT_MS`.
pub fn agent_activity(status: &EngineStatus, last_tool: &str, last_tool_ms: u64, now: u64, own: &OwnRuns, notes_played: u32) -> Option<AgentActivity> {
    // A replay records the synth from its first call to its end, the gaps between calls included,
    // so it holds the strip over the file, trajectory or notes a replayed call plays.
    if let Some(r) = &status.replay {
        let playing = match (&status.midi_playback, &status.trajectory, status.audition.as_ref().filter(|a| now < a.until_ms)) {
            (Some(p), _, _) => format!("MIDI file {}", p.name),
            (None, Some(t), _) => format!("trajectory {}", t.name),
            (None, None, Some(a)) => format!("{} {}", a.notes.iter().map(|&n| note_name(n)).collect::<Vec<_>>().join(" "), panel_text(a.panel)),
            (None, None, None) => "between calls".into(),
        };
        let elapsed = now.saturating_sub(r.started_ms);
        // The strip clips its text to the bar, so the instruction goes before the names: a long
        // file name then clips only itself. The session's id goes to the tooltip.
        return Some(AgentActivity {
            kind: Kind::Measuring,
            text: format!("{HANDS_OFF}  {}  {}  {playing}", recording_task("replay_session"), clock(elapsed)),
            detail: format!("replay_session, session {}", r.session),
            progress: (r.duration_ms > 0).then(|| (elapsed as f32 / r.duration_ms as f32).min(1.0)),
            holds_synth: true,
            panels: [true; 3],
        });
    }
    if let Some(p) = &status.midi_playback {
        return Some(AgentActivity {
            kind: Kind::MidiFile,
            text: format!("MIDI FILE  {}", format_progress(p.elapsed_ms, p.duration_ms, &p.name)),
            detail: String::new(),
            progress: Some(p.progress),
            holds_synth: true,
            panels: [true; 3],
        });
    }
    let agent_audition = status.audition.as_ref().filter(|a| Some(a.started_ms) != own.audition_started_ms);
    // compare_gesture may record a trajectory of up to 30 s, longer than the tail.
    let gesture = status
        .trajectory
        .as_ref()
        .filter(|t| Some(t.started_ms) != own.trajectory_started_ms && t.started_ms >= last_tool_ms);
    let measuring = RECORDING_TOOLS.contains(&last_tool)
        && (now.saturating_sub(last_tool_ms) < MEASURE_TAIL_MS
            || gesture.is_some()
            || agent_audition.is_some_and(|a| a.started_ms >= last_tool_ms && now < a.until_ms + MEASURE_TAIL_MS));
    if measuring {
        let at = agent_audition.filter(|a| a.started_ms >= last_tool_ms);
        let note = match (at, gesture) {
            (Some(a), _) => format!("note {} ({}) {}", notes_played.max(1), a.notes.iter().map(|&n| note_name(n)).collect::<Vec<_>>().join(" "), panel_text(a.panel)),
            (None, Some(t)) => format!("trajectory {}", t.name),
            (None, None) => "starting the recorder".into(),
        };
        return Some(AgentActivity {
            kind: Kind::Measuring,
            text: format!("{HANDS_OFF}  {}  {note}  {}", recording_task(last_tool), clock(now.saturating_sub(last_tool_ms))),
            detail: format!("Tool: {last_tool}"),
            progress: gesture.filter(|_| at.is_none()).map(|t| t.progress),
            holds_synth: true,
            panels: at.map_or([true; 3], |a| panel_mask(a.panel)),
        });
    }
    if let Some(t) = &status.trajectory
        && Some(t.started_ms) != own.trajectory_started_ms
    {
        return Some(AgentActivity {
            kind: Kind::Trajectory,
            text: format!("TRAJECTORY  {}", format_progress(t.elapsed_ms, t.duration_ms, &t.name)),
            detail: String::new(),
            progress: Some(t.progress),
            holds_synth: true,
            panels: [true; 3],
        });
    }
    if let Some(a) = agent_audition.filter(|a| now < a.until_ms) {
        let notes = a.notes.iter().map(|&n| note_name(n)).collect::<Vec<_>>().join(" ");
        let tool = if last_tool.is_empty() { "audition" } else { last_tool };
        return Some(AgentActivity {
            kind: Kind::Audition,
            text: format!("PLAYING  {notes} {}", panel_text(a.panel)),
            detail: format!("Tool: {tool}"),
            progress: None,
            holds_synth: true,
            panels: panel_mask(a.panel),
        });
    }
    let ago = now.saturating_sub(last_tool_ms);
    if !last_tool.is_empty() && ago < AGENT_RECENT_MS {
        return Some(AgentActivity {
            kind: Kind::Recent,
            text: format!("last call {} s ago", ago / 1000),
            detail: format!("Tool: {last_tool}"),
            progress: None,
            holds_synth: false,
            panels: [false; 3],
        });
    }
    None
}

/// Keys sounding now and who is playing them. `sent` is the keys held on each panel by the send log,
/// a bit per key: a mode that speaks or sings reports its notes nowhere else, and `others` is who
/// sends those. Keys played on the synth itself never light here.
pub fn lit_keys(status: &EngineStatus, own: &OwnRuns, sent: &[u128; 3], others: KeySource, now: u64) -> Vec<(u8, KeySource)> {
    let mut keys = Vec::new();
    if let Some(t) = &status.trajectory {
        let src = if Some(t.started_ms) == own.trajectory_started_ms { KeySource::Window } else { KeySource::Agent };
        keys.extend(status.held_notes.iter().map(|&n| (n, src)));
    }
    if status.midi_playback.is_some() {
        keys.extend(status.playback_notes.iter().map(|&(_, n)| (n, KeySource::Agent)));
    }
    if let Some(a) = status.audition.as_ref().filter(|a| now < a.until_ms) {
        let src = if Some(a.started_ms) == own.audition_started_ms { KeySource::Window } else { KeySource::Agent };
        keys.extend(a.notes.iter().map(|&n| (n, src)));
    }
    let any = sent.iter().fold(0, |all, panel| all | panel);
    for n in (0..128).filter(|n| any >> n & 1 == 1) {
        if !keys.iter().any(|&(k, _)| k == n) {
            keys.push((n, others));
        }
    }
    keys
}

/// Panels sounding notes now, from any source the engine reports.
pub fn sounding_panels(status: &EngineStatus, now: u64) -> [bool; 3] {
    let mut on = [false; 3];
    let mut mark = |panel: Option<u8>| {
        for (o, m) in on.iter_mut().zip(panel_mask(panel)) {
            *o |= m;
        }
    };
    if status.trajectory.is_some() && !status.held_notes.is_empty() {
        mark(None);
    }
    if status.midi_playback.is_some() {
        for &(p, _) in &status.playback_notes {
            mark(p);
        }
    }
    if let Some(a) = status.audition.as_ref().filter(|a| now < a.until_ms) {
        mark(a.panel);
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::{AuditionStatus, ConnectionStatus, TrajectoryProgress, WireLayout};

    pub fn idle_status() -> EngineStatus {
        EngineStatus {
            connection: ConnectionStatus::Disconnected,
            demo: false,
            midi_enabled: false,
            available_ports: Vec::new(),
            port_override: None,
            trajectory: None,
            midi_playback: None,
            playback_notes: Vec::new(),
            held_notes: Vec::new(),
            held_keys: Vec::new(),
            audition: None,
            messages_sent: 0,
            messages_received: 0,
            device_identity: None,
            capabilities: None,
            layout: WireLayout::default(),
            mode_detected: false,
            midi_input_open: None,
            mode_probe_error: None,
            last_sysex: None,
            keyboard_notes_seen: Default::default(),
            replay: None,
        }
    }

    const NOW: u64 = 1_000_000;

    #[test]
    fn status_polling_keeps_the_banner_but_releases_the_fast_frame_timer() {
        use super::super::{FRAME, MCP_PULSE_MS, panel_frame};
        let mut st = idle_status();
        let own = OwnRuns::default();
        for age in [0, MCP_PULSE_MS - 1, MCP_PULSE_MS, 9_999, AGENT_RECENT_MS] {
            let a = agent_activity(&st, "get_synth_status_and_patch", NOW - age, NOW, &own, 0);
            assert_eq!(a.is_some(), age < AGENT_RECENT_MS);
            assert_eq!(panel_frame(&st, a.as_ref(), age, false).as_millis(), if age < MCP_PULSE_MS { 50 } else { 250 });
            assert_eq!(panel_frame(&st, a.as_ref(), age, true), FRAME);
        }
        let a = agent_activity(&st, "measure", NOW - 3_000, NOW, &own, 0);
        assert_eq!(panel_frame(&st, a.as_ref(), 3_000, false), FRAME);
        st.trajectory = Some(TrajectoryProgress { name: "window".into(), progress: 0.5, elapsed_ms: 1, duration_ms: 2, started_ms: 42 });
        assert_eq!(panel_frame(&st, None, 30_000, false), FRAME);
        st.trajectory = None;
        st.audition = Some(AuditionStatus { notes: vec![60], panel: None, started_ms: NOW, until_ms: NOW + 100 });
        assert_eq!(panel_frame(&st, None, 30_000, false), FRAME);
    }

    #[test]
    fn idle_and_old_calls_show_nothing() {
        let st = idle_status();
        assert_eq!(agent_activity(&st, "", 0, NOW, &OwnRuns::default(), 0), None);
        assert_eq!(agent_activity(&st, "apply_semantic_patch", NOW - AGENT_RECENT_MS, NOW, &OwnRuns::default(), 0), None);
        let recent = agent_activity(&st, "apply_semantic_patch", NOW - 3_000, NOW, &OwnRuns::default(), 0).unwrap();
        assert_eq!(recent.kind, Kind::Recent);
        assert!(!recent.holds_synth);
        assert!(recent.text.contains("3 s ago"), "{}", recent.text);
    }

    #[test]
    fn a_measurement_holds_the_synth_between_notes() {
        let mut st = idle_status();
        let own = OwnRuns::default();
        st.audition = Some(AuditionStatus { notes: vec![60], panel: Some(1), started_ms: NOW - 2_000, until_ms: NOW - 1_000 });
        // In the gap after a note, well past the pulse of the tool call.
        let a = agent_activity(&st, "measure", NOW - 20_000, NOW, &own, 4).unwrap();
        assert_eq!(a.kind, Kind::Measuring);
        assert!(a.holds_synth);
        assert_eq!(a.panels, [false, true, false]);
        assert!(a.text.contains("note 4 (C4) on CENTER"), "{}", a.text);
        // Long after the last note it is over.
        let done = agent_activity(&st, "measure", NOW - 20_000, NOW + MEASURE_TAIL_MS + 1_000, &own, 4);
        assert!(done.is_none());
    }

    #[test]
    fn every_recording_tool_holds_the_synth_between_notes() {
        let mut st = idle_status();
        let own = OwnRuns::default();
        // calibrate_tuning, 400 ms after its 20th key, long after the tool call.
        st.audition = Some(AuditionStatus { notes: vec![67], panel: Some(2), started_ms: NOW - 1_400, until_ms: NOW - 400 });
        for tool in RECORDING_TOOLS {
            let a = agent_activity(&st, tool, NOW - 30_000, NOW, &own, 20).unwrap();
            assert_eq!(a.kind, Kind::Measuring, "{tool}");
            assert!(a.holds_synth, "STOP (PANIC) stays up for {tool}");
            assert!(a.text.starts_with("Recording: hands off  "), "{}", a.text);
            assert!(!a.text.contains('_'), "the task in words, not the tool's name: {}", a.text);
            assert_eq!(a.detail, format!("Tool: {tool}"));
        }
    }

    /// A replay take reads as MEASURING from its start to its end: in a gap between replayed calls
    /// long after the last mark, and over a MIDI file a replayed call plays.
    #[test]
    fn a_replay_take_reads_as_recording_between_and_during_its_calls() {
        use ps3300_midi::ReplayStatus;
        let mut st = idle_status();
        let own = OwnRuns::default();
        st.replay = Some(ReplayStatus { session: "gig".into(), started_ms: NOW - 65_000, duration_ms: 130_000 });
        // A replayed apply_semantic_patch marked 30 s ago, nothing sounding now.
        let gap = agent_activity(&st, "apply_semantic_patch", NOW - 30_000, NOW, &own, 0).unwrap();
        assert_eq!(gap.kind, Kind::Measuring);
        assert!(gap.holds_synth);
        assert_eq!(gap.progress, Some(0.5));
        assert_eq!(gap.text, "Recording: hands off  replaying a session  01:05  between calls");
        assert_eq!(gap.detail, "replay_session, session gig", "the session's id in the tooltip");
        st.midi_playback = Some(TrajectoryProgress { name: "song.mid".into(), progress: 0.1, elapsed_ms: 1_000, duration_ms: 10_000, started_ms: NOW - 1_000 });
        let file = agent_activity(&st, "replay_session", NOW - 65_000, NOW, &own, 0).unwrap();
        assert_eq!(file.kind, Kind::Measuring);
        assert!(file.text.contains("MIDI file song.mid"), "{}", file.text);
        st.replay = None;
        assert_eq!(agent_activity(&st, "replay_session", NOW - 65_000, NOW, &own, 0).unwrap().kind, Kind::MidiFile, "after the take, as before");
    }

    /// The strip is clipped to its bar, so the safety instruction comes before the names, whose
    /// length has no bound.
    #[test]
    fn a_replay_strip_says_hands_off_before_any_name() {
        use ps3300_midi::ReplayStatus;
        let mut st = idle_status();
        st.replay = Some(ReplayStatus { session: "s".repeat(200), started_ms: NOW - 1_000, duration_ms: 10_000 });
        st.midi_playback = Some(TrajectoryProgress { name: "f".repeat(200), progress: 0.1, elapsed_ms: 1, duration_ms: 10, started_ms: NOW });
        let a = agent_activity(&st, "replay_session", NOW - 1_000, NOW, &OwnRuns::default(), 0).unwrap();
        assert!(a.text.starts_with("Recording: hands off  replaying a session  00:01  MIDI file f"), "{}", a.text);
    }

    #[test]
    fn a_long_gesture_trajectory_reads_as_recording() {
        let mut st = idle_status();
        st.trajectory = Some(TrajectoryProgress { name: "siren".into(), progress: 0.4, elapsed_ms: 12_000, duration_ms: 30_000, started_ms: NOW - 12_000 });
        let a = agent_activity(&st, "compare_gesture", NOW - 12_500, NOW, &OwnRuns::default(), 0).unwrap();
        assert_eq!(a.kind, Kind::Measuring);
        assert!(a.holds_synth);
        assert_eq!(a.progress, Some(0.4));
        assert!(a.text.contains("trajectory siren") && a.text.starts_with("Recording: hands off  comparing a gesture"), "{}", a.text);
        // The same trajectory under a tool that does not record is a plain trajectory.
        let t = agent_activity(&st, "play_trajectory", NOW - 12_500, NOW, &OwnRuns::default(), 0).unwrap();
        assert_eq!(t.kind, Kind::Trajectory);
    }

    #[test]
    fn runs_the_window_started_are_not_agent_runs() {
        let mut st = idle_status();
        st.trajectory = Some(TrajectoryProgress { name: "Cluster to Chord".into(), progress: 0.5, elapsed_ms: 1, duration_ms: 2, started_ms: 42 });
        st.held_notes = vec![62];
        st.audition = Some(AuditionStatus { notes: vec![64], panel: None, started_ms: 50, until_ms: NOW + 500 });
        let own = OwnRuns { trajectory_started_ms: Some(42), audition_started_ms: Some(50) };
        assert_eq!(agent_activity(&st, "", 0, NOW, &own, 0), None);
        assert_eq!(lit_keys(&st, &own, &[0; 3], KeySource::Agent, NOW), vec![(62, KeySource::Window), (64, KeySource::Window)]);
        let agent = agent_activity(&st, "", 0, NOW, &OwnRuns::default(), 0).unwrap();
        assert_eq!(agent.kind, Kind::Trajectory);
        assert_eq!(lit_keys(&st, &OwnRuns::default(), &[0; 3], KeySource::Window, NOW), vec![(62, KeySource::Agent), (64, KeySource::Agent)]);
    }

    /// A mode that speaks sends its keys with nothing of them in the status. They light as its
    /// starter's, each once, and a key the status names keeps its own player. Seen failing with
    /// `sent` left unread: no key was lit.
    #[test]
    fn the_keys_a_mode_sends_are_lit() {
        let mut st = idle_status();
        let sent = [1 << 60 | 1 << 64, 1 << 60, 1 << 67];
        let own = OwnRuns { trajectory_started_ms: None, audition_started_ms: Some(50) };
        assert_eq!(lit_keys(&st, &own, &sent, KeySource::Window, NOW), [60, 64, 67].map(|n| (n, KeySource::Window)));
        st.audition = Some(AuditionStatus { notes: vec![64], panel: None, started_ms: 50, until_ms: NOW + 500 });
        let lit = lit_keys(&st, &own, &sent, KeySource::Agent, NOW);
        assert_eq!(lit, [(64, KeySource::Window), (60, KeySource::Agent), (67, KeySource::Agent)]);
    }

    #[test]
    fn midi_file_playback_is_always_an_agent_run() {
        let mut st = idle_status();
        st.midi_playback = Some(TrajectoryProgress { name: "song.mid".into(), progress: 0.25, elapsed_ms: 72_000, duration_ms: 220_000, started_ms: 1 });
        st.playback_notes = vec![(Some(0), 48), (Some(2), 72)];
        let a = agent_activity(&st, "get_synth_status_and_patch", NOW - 1_000, NOW, &OwnRuns::default(), 0).unwrap();
        assert_eq!(a.kind, Kind::MidiFile);
        assert_eq!(a.progress, Some(0.25));
        assert!(a.text.contains("01:12.0 / 03:40.0 | song.mid"), "{}", a.text);
        assert_eq!(sounding_panels(&st, NOW), [true, false, true]);
    }

    #[test]
    fn agent_notes_count_each_new_audition_once() {
        let mut st = idle_status();
        let own = OwnRuns::default();
        let mut n = AgentNotes::default();
        for (i, start) in [NOW + 100, NOW + 100, NOW + 900].into_iter().enumerate() {
            st.audition = Some(AuditionStatus { notes: vec![60], panel: None, started_ms: start, until_ms: start + 300 });
            n.observe(&st, &own, NOW);
            assert_eq!(n.count, [1, 1, 2][i]);
        }
        n.observe(&st, &own, NOW + 5_000);
        assert_eq!(n.count, 0, "a new tool call starts the count again");
        assert_eq!(note_name(60), "C4");
    }
}
