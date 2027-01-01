//! The window, the command line and the MCP tools stay one surface: every tool, and every action
//! or kind of one, has a row in `ps3300_mcp::capabilities::MANIFEST`, every window control the
//! manifest names calls its tool through the router, the window changes the synth only through the
//! router (but for the continuous gestures and PANIC below), and every command line alias names a
//! tool.
//!
//! What is not true yet is listed in `KNOWN_GAPS`, one section per piece of work that closes it.
//! The test fails on a gap that is not listed and on a listed gap that has closed, so the list
//! shrinks as the work lands and never hides a new gap. `KNOWN_GAP_COUNT` says how many there are.
//!
//! A control calls its tool through one helper, `invoke`, with the tool's name as a literal and,
//! for a tool with an `action` or a `kind`, the value as a literal after it:
//! `invoke("looper", "stop", ...)`. That is what lets this test see which actions are wired.
//!
//! Two more checks stand here because they read every crate or every tool: a public module of
//! `ps3300-core` that no running code uses fails unless `WAITING_MODULES` lists it, and the tool
//! list a client loads stays inside a budget of characters (`TOOL_BUDGET`, `NEW_TOOL_BUDGET`,
//! `LIST_BUDGET`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::capabilities::{Capability, Cli, MANIFEST, Part, Window, row_faults};
use serde_json::{Map, Value, json};

mod source;
use source::{Running, is_name, leading_literals, method_calls, public_methods, running, rust_files, test_modules};

/// Direct engine calls the window keeps, as (file, function, engine method), and why. The router
/// is the door for everything else.
///
/// This list and the ones below that a test holds against the code have no number: two branches that
/// each add a row and raise it by one would merge into a list a row longer than its number.
const ALLOWED_DIRECT: &[(&str, &str, &str, &str)] = &[
    ("app.rs", "apply_edits", "write", "a knob drag is a continuous gesture, applied each frame without an undo step per frame"),
    ("app.rs", "hold_keys", "sustain", "a key pressed in the window is a held-key gesture: it sounds from the press"),
    ("app.rs", "hold_keys", "release", "a key let go in the window is a held-key gesture: it ends at the release"),
    ("app.rs", "panic", "send_panic", "PANIC stops the engine itself, so nothing between the button and the synth can hold it up"),
    ("app.rs", "take_control", "window_took_control", "the window taking control is the window's own claim on the lease"),
    ("app.rs", "touch", "window_touched", "a control moved in the window is the window's own claim on the lease, as take_control is"),
    ("app.rs", "stop_file", "stop_midi_file", "the strip's Stop ends an agent's file and leaves held keys sounding, which no tool may do for the person"),
    ("app.rs", "mark_cord", "write", "the player's checkbox records a mark only while the displayed route and checklist revision still match"),
    ("sound_lab/find/exact.rs", "read_exact", "verify_current_image", "the window checks the player's 10-bit baseline on the selected route before a trial or return"),
    ("sound_lab/find/exact.rs", "advance_exact", "send_exact_edit", "Try and Return send one guarded dial edit tied to the window's confirmed image, route and history"),
    ("sound_lab/find/exact.rs", "advance_exact", "verify_current_image", "the window has to read back the entire trial or return before accepting the change"),
    ("sound_lab/find/exact.rs", "advance_exact", "verify_probe_image", "Check and return needs a fresh, passive read on the interrupted trial's route without loading a different patch"),
];

/// The server's own methods the window calls, which the router does not see, as (file, function,
/// method, tool, why). One that does a tool's work names the tool, and that tool's gap stays in
/// `KNOWN_GAPS` for as long as the call stands. One that no tool does names none.
const ALLOWED_SERVER: &[(&str, &str, &str, &str, &str)] = &[
    ("signal_path.rs", "ears", "a_run_reads_the_mic", "", "reads whether the mode that runs hears a microphone, for the signal path on the pages that play; it changes nothing"),
    ("heard_return.rs", "begin_check", "prepare", "measure", "Check the sound: what the tool's check runs, held by the window so that Stop and a control used in it end it"),
    ("heard_return.rs", "poll_check", "may_run", "", "asks whether a check could run now, while a press waits for an assistant's sound to end; it changes nothing"),
    ("sound_lab/drift.rs", "drift_page", "prepare", "", "the drift check in Sound Lab, which plays, compares with its reference and moves FINE when the player asked for that; no tool does it"),
    ("heard_return.rs", "last_heard", "last_heard","", "reads what the last Check the sound found, the window's own or an assistant's; it changes nothing"),
    ("change_strip.rs", "read", "asked_now", "", "reads the change asked for, with what it would move from the sound as it is now; it changes nothing"),
    ("change_strip.rs", "read", "follows", "", "reads which movement a change started still plays; it changes nothing"),
    ("change_strip.rs", "read", "way_back", "", "reads whether there is a sound to go back to; it changes nothing"),
    ("change_strip.rs", "stop_before_a_step", "clear_for_a_step", "undo_or_redo", "Undo and Redo stop a movement first: the function the tool calls"),
    ("change_strip.rs", "change_pressed", "end_movement", "", "ends a movement on its exact values before Do it or the way back touches the synth, whose PANIC would leave steps"),
    ("change_strip.rs", "stop_the_movement", "stop_movement", "run_policy", "Stop Rising hum, and PATCH on Stage: ends the run a change started and leaves the change"),
    ("change_strip.rs", "change_pressed", "preview", "apply_semantic_patch", "Show me: the function the tool's dry_run calls"),
    ("change_strip.rs", "change_pressed", "carry_out", "apply_semantic_patch", "Do it: the function the tool calls"),
    ("change_strip.rs", "change_pressed", "back_to_yours", "undo_or_redo", "Back to your sound: the function the tool's direction restore calls"),
    ("scenes.rs", "load_scene", "change_for", "", "marks the person's sound as the one to go back to as a scene an assistant asked for is loaded; the person's own scene loads without it"),
    ("app.rs", "macro_temperament", "temperament_was_set", "set_microtuning", "1977 Drift and Equal Temp leave the record the tool leaves of a scale, which a kept sound keeps; it sends nothing"),
    ("app.rs", "on_exit", "close_drones", "", "the window closing lets a held pulse go and its FINE back; it is no control"),
    ("pulse.rs", "pulse_view", "pulse_now", "", "reads the pulse that is held, or how the last one ended; it changes nothing"),
    ("pulse.rs", "pulse_view", "synth_is_free", "", "waits for what an assistant played to put its fields back before the pulse is struck; it changes nothing"),
    ("pulse.rs", "pulse_view", "character_now", "", "reads the tuning character in use; it changes nothing"),
    ("pulse.rs", "pulse_view", "start_window_pulse", "hold_beating_drone", "START on the Pulse page runs the tool's own hold, waiting when it is unsure and putting FINE back"),
    ("pulse.rs", "pulse_view", "stop_window_pulse", "hold_beating_drone", "STOP on the Pulse page ends the hold this window started and no other"),
    ("pulse.rs", "pulse_view", "choose_character", "set_microtuning", "NATURAL, STEADY and SPREAD on the Pulse page run the tool's own tuning characters"),
    ("recorder.rs", "new", "data_dir", "", "reads the shared storage location to find earlier sessions without consulting the user's home"),
    ("recorder.rs", "keep_loop", "data_dir", "", "uses the same recordings root for the window's loop save as for agent saves"),
    ("sound_lab.rs", "sound_lab", "active_job_summary", "", "reads the active job for the monitor without changing it"),
    ("say_recording.rs", "look", "recordings_to_say", "", "lists the recordings a sentence can be learned from, off the window's thread; it changes nothing"),
    ("say_recording.rs", "choose", "recording_to_say", "", "reads the one that was chosen, off the window's thread; it changes nothing"),
    ("say_recording.rs", "choose", "recording_picked", "", "reads the one the person chose in the system's dialog, off the window's thread; it changes nothing"),
    ("say_recording.rs", "form", "learn_sentence", "voice_to_gesture", "Learn it: the function behind the tool's say_from_a_key, held by the window so that closing it ends the work"),
    ("sound_lab/discovery.rs", "perform_motion_if", "active_job_summary", "", "checks for a competing job before a Sound Lab preview"),
    ("sound_lab/discovery.rs", "perform_motion_if", "guard_lab_motion", "", "arms the return level watch before the first note and checks that it follows the admitted motion"),
    ("sound_lab/sweep.rs", "poll", "job_json", "get_job", "polls the measurement the player started"),
    ("sound_lab/idea.rs", "ideas", "profile", "", "reads whether agents have the tool that answers an invitation, before the page offers one; it changes nothing"),
    ("sound_lab/find.rs", "ready_find", "active_job_summary", "", "looks for a job in the way before Find a Sound changes the sound; it changes nothing"),
    ("sound_lab/find.rs", "find_page", "sentences_came_from", "", "tells the app which recording the sentences made on this page came from, for a performance's take; it sends nothing"),
    ("sound_lab/find.rs", "apply_find_choice", "sound_came_from", "", "tells the app which recording the sound it just set was found by, for a performance's take; it sends nothing"),
    ("keep/turned.rs", "turned_block", "turned_phrase", "", "reads the knobs turned on the synth under the sentence that plays or played last; it changes nothing"),
    ("keep/turned.rs", "turned_block", "keep_turned_phrase", "", "Keep that part saves the sentence as the person's own hand turned it, which no tool does"),
    ("keep/turned.rs", "turned_block", "sentence_as_it_was", "", "Back to the sound as it was forgets the knobs the person's own hand turned, which no tool does"),
    ("sound_lab/find/keys.rs", "start", "keep", "voice_to_gesture", "Start, under Play it from the keys: the function behind the tool's play_from_a_key"),
    ("breath.rs", "weave", "weave_kept", "voice_to_gesture", "Make it breathe, in Find a Sound and on Play from the keys: the function behind play_from_a_key's texture for a strike that is kept already"),
    ("saved_speech/own.rs", "read", "movement_of", "voice_to_gesture", "From a WAV… in the Movement row: the reading the tool's save_expression keeps, which the page keeps under a name of its own"),
    ("saved_speech.rs", "keep_from_a_wav", "movement_came_from", "", "tells the app which recording the movement it just kept came from, for a performance's take; it sends nothing"),
    ("app.rs", "watch_own_trajectory","guard_window_trajectory", "", "the level guard watches what the window plays; it is no control"),
    ("app.rs", "watch_own_keys", "guard_window_keys", "", "the level guard watches the keys the window holds; it is no control"),
    ("recorder.rs", "new", "window_finish_left_behind", "", "at launch, the takes an earlier run left half written are closed; it is no control"),
    ("recorder.rs", "close", "close_recorder", "", "the window closing keeps the take that runs; it is no control"),
    ("recorder.rs", "going", "window_recording", "record_session", "the line beside Record, read every frame"),
    ("recorder.rs", "start", "window_record", "record_session", "Record"),
    ("recorder.rs", "stop", "window_record_stop", "record_session", "Stop, where Record was"),
    ("recorder.rs", "keep", "window_keep_last", "capture_last", "Keep last minute"),
    ("performances.rs", "performances_block", "played_last", "", "says what Keep this performance would keep; it changes nothing"),
    ("performances.rs", "keep_this", "keep_performance", "performances", "Keep this performance"),
    ("performances.rs", "keep_this", "sentence_dials_stand", "", "tells the record of what played last where Saved speech shows its dials, which only the window has; it sends nothing"),
    ("performances.rs", "could_open", "could_open_performance", "performances", "Open, asked before anything that plays ends for it"),
    ("performances.rs", "open_it", "open_performance", "performances", "Open, As saved and Fitted to today"),
    ("performances.rs", "performance_pressed", "export_performance", "performances", "Export"),
    ("performances.rs", "performance_pressed", "move_window_phrase", "update_policy", "Hear it"),
    ("performances.rs", "performance_pressed", "rest_window_policy", "run_policy", "Stop, which lets a held key go first"),
    ("performances.rs", "play_keys", "window_policy_keys", "", "a key held on screen is the hand of the person playing, as it is on Stage"),
    ("performances.rs", "end", "stop_window_policy", "", "a Stage mode, a scene, another performance or the window closing ends the run Open started"),
    ("performances.rs", "runs", "window_policy_ended", "", "reads how that run ended; it changes nothing"),
    ("performances.rs", "until_free", "synth_is_free", "", "waits for what played to put its fields back before a sound is opened or a movement starts; it changes nothing"),
    ("stage_live.rs", "read", "match_look", "", "reads the record MATCH's figure is drawn from; it changes nothing"),
    ("stage_view.rs", "player", "job_json", "get_job", "reads the current window-owned Chirp job for the phrase and syllable on each frame"),
    ("stage_switch.rs", "start", "start_stage_policy", "run_policy", "Stage carries the original MIDI route and PANIC count through setup and keeps analog speech private through restoration"),
    ("stage_switch.rs", "start", "start_window_witness", "run_policy", "False Witness needs the original window gesture, MIDI route and PANIC count to admit its pair of notes"),
    ("stage_switch.rs", "choose", "rest_window_policy", "run_policy", "Stage's MODE switch turned away from a mode, which ends the run it started, a saved sentence's once the keys are up"),
    ("stage_switch.rs", "cut_sentence", "stop_window_policy", "run_policy", "Stop now, on a saved sentence that waits for the keys to be let go"),
    ("stage_switch.rs", "move_running_sentence", "move_window_phrase", "update_policy", "the dials of Play from the keys and Hear it, for the window's own run"),
    ("stage_switch.rs", "move_running_movement", "move_window_gesture", "update_policy", "Depth on Play from the keys, for the window's own run"),
    ("stage_switch.rs", "anothers_job", "active_job_summary", "", "looks for a job in the way before a saved sentence starts; it changes nothing"),
    ("stage_switch.rs", "anothers_job", "window_policy_ended", "", "reads whether the kept performance that is open still plays, since a start ends it; it changes nothing"),
    ("stage_switch.rs", "sentence_ended", "job_json", "get_job", "reads what the window's own run put back when a saved sentence ended"),
    ("stage_switch.rs", "synth_went", "stop_window_policy", "", "the synth went away under the window's mode, which waits for it; it is no control"),
    ("stage_switch.rs", "poll_inner", "window_policy_ended", "", "reads how the window's own run ended; it changes nothing"),
    ("stage_switch.rs", "follow_mic", "window_policy_without_mic", "", "reads why the window's own run has no microphone; it changes nothing"),
    ("stage_switch.rs", "press_keys", "window_policy_keys", "", "a key held on screen is the hand of the person playing, as the front panel's keyboard is"),
    ("stage_switch.rs", "let_go_keys", "window_policy_keys", "", "lets go of the keys held on screen; it is no control"),
    ("stage_switch.rs", "press_push", "window_policy_push", "", "a push held on screen is the hand of the person playing; an agent's is update_policy's push"),
    ("stage_switch.rs", "release_push", "window_policy_push", "", "lets go of the push held on screen; it is no control"),
    ("stage_switch.rs", "close", "stop_window_policy", "", "the window closing stops the mode it started; it is no control"),
    ("stage_switch.rs", "close", "window_policy_ended", "", "waits for that mode to have put its fields back; it changes nothing"),
    ("stage_switch.rs", "update_running_policy", "update_window_policy", "update_policy", "the window's Stage job takes sensitivity, gesture and mode controls at a tick boundary"),
    ("stage_switch/drawn.rs", "movement_live", "job_json", "get_job", "reads where the movement stands that the window's own run plays, for the line drawn there; it changes nothing"),
    ("movement.rs", "movement_window", "movement_drawn_from", "", "tells the app that a movement kept here came from the recording of the one it was drawn from, for a performance's take; it sends nothing"),
];

/// The server's functions that do a tool's work, or play, and are no methods of its, as (module or type,
/// function). The window calls them by that name, and each call has a row in `ALLOWED_SERVER` as a
/// method's has. `Check` is two types: Check the sound's, and the drift check's in Sound Lab.
const SERVER_WORK: &[(&str, &str)] = &[
    ("played_sound", "keep"),
    ("played_sound", "weave_kept"),
    ("played_sound", "movement_of"),
    ("Check", "prepare"),
    ("Check", "may_run"),
];

/// The server's methods that hand out a part of it and do nothing themselves.
const SERVER_PARTS: &[&str] = &["engine", "characters", "hub", "atlas", "idea_desk", "phrases", "expressions", "change_desk", "performance_store"];

/// Engine methods that change neither the synth nor what the engine holds of it. A public method
/// of `Engine` is in this list or in `MUTATORS`.
const READERS: &[&str] = &[
    "policy_generation",
    "policy_return",
    "route_generation",
    "connection_status",
    "recent_writes",
    "rejected_starts",
    "midi_refusal",
    "worker_status",
    "grid_tick",
    "all_sent_since",
    "policy_timer", // Reads connection state and returns a private timer for the caller.
    "tick_lateness",
    "longest_tick",
    "recent_tick_skips",
    "send_log",
    "read",
    "wake",
    "revision",
    "set_repaint_callback",
    "status",
    "live_patch",
    "mark_mcp_activity",
    "check_control",
    "session_tuning",
    "control_status",
    "fine_stream_for",
    "playback_generation",
    "playback_panels",
    "panic_count",
    "playback_epoch",
    "probe_epoch",
    "sounding_fine_cents",
    "image_on_synth",
    "try_match_patch",
    "pots_on_synth",
    "sounding_pot_cents",
    "program_change_pending",
    "pot_law",
    "has_edit_buffer",
    "received_program",
    "received_programs_since",
    "status_reply_since",
    "last_edit_buffer_dump",
    "cc_last_sent",
    "policy_status",
    "restored_by",
    "patch_under_run",
    "pots_under_run",
    "servo_status",
    "run_ticks",
];

/// Engine methods that change the synth or what the engine holds of it.
const MUTATORS: &[&str] = &[
    "hold_worker",
    "return_low_bits",
    "slot_read",
    "follow_voice",
    "follow_phrase",
    "begin_work",
    "start_playback_for",
    "strike_for",
    "set_demo",
    "set_global_channel",
    "request_current_dump_on",
    "verify_current_image",
    "verify_probe_image",
    "send_exact_edit",
    "for_run",
    "claim_control",
    "claim_for_launch",
    "undo_launch_claim",
    "release_control",
    "record_session_tuning",
    "record_session_tuning_on",
    "try_lock_slot_write",
    "shutdown",
    "panic_confirmed",
    "write",
    "program_change",
    "pick_program",
    "try_request_current_dump",
    "request_current_dump",
    "send_current_dump",
    "select_port",
    "reconnect_port",
    "play_trajectory",
    "play_trajectory_at",
    "play_lab_trajectory",
    "play_sequence",
    "play_sequence_patched",
    "audition",
    "audition_on",
    "try_audition_on",
    "audition_armed",
    "sustain",
    "release",
    "send_panic",
    "stop_and_panic",
    "stop_trajectory",
    "window_took_control",
    "window_touched",
    "stop_midi_file",
    "stop_what_moves",
    "start_fine_trim",
    "trim_fine",
    "end_fine_trim",
    "write_pots",
    "try_write_pots",
    "send_edit_buffer_dump",
    "send_channel_messages",
    "send_probe_messages",
    "write_program",
    "set_policy_status",
    "set_replay_status",
    "set_servo_status",
    "device_inquiry",
    "try_device_inquiry",
    "request_program_dump",
    "try_request_program_dump",
    "arm_restore",
    "try_arm_policy_restore",
    "write_restorable",
    "write_restorable_observed",
    "ride",
    "finish_restore",
    "finish_restore_observed",
];

/// The command line flags that stay flags, each with why: a way to run the program, not a
/// preference. Every other flag of `Cli` in main.rs is a standing preference that the window
/// keeps as a setting, so a flag added there is a gap until it has a setting or a line here.
const STARTUP_ONLY: &[(&str, &str)] = &[
    ("mcp_stdio", "a way to run: MCP on standard input and output, for a client that starts the program itself"),
    ("headless", "a way to run: the engine and the MCP server with no window"),
    ("no_midi", "the MIDI port is claimed when the engine starts, so leaving it alone is decided before anything opens"),
    ("spike", "a hardware test run that owns the synth and exits when done"),
    ("out", "where a hardware test run writes, for that run only"),
    ("max_minutes", "a hardware test run's time limit, for that run only"),
    ("only", "which items a hardware test run does, for that run only"),
    ("hub_soak", "a run that only watches the audio input and exits when done"),
];

/// The tools each side does not call, pinned so a new exemption is a decision seen in review. The
/// numbers stay: an exemption takes a tool from a person's reach, so adding one is a second line to question.
const WINDOW_EXEMPT: [&str; 4] = ["acquire_control", "audition_chord", "release_control", "stop_trajectory_and_panic"];
const CLI_EXEMPT: [&str; 2] = ["acquire_control", "release_control"];

/// How many gaps `KNOWN_GAPS` holds. A change that closes one lowers this. A change that opens one
/// has to raise it, which is the line for a reviewer to question. After a merge of two branches that
/// each opened one, count again: both raised it by one, and Git takes that for the same change.
///
/// A gap is counted per tool, however many rows the tool has.
const KNOWN_GAP_COUNT: usize = 66;

/// The rows that say Palette, pinned until the window has one: no person reaches these in the
/// window today, and the one gap "no palette lists the tools" stands for them all. A new row that
/// leans on it is a line here for a reviewer to question.
const PALETTE_ROWS: &[&str] = &[
    "calibrate_tuning",
    "cancel_job",
    "capture_voice",
    "compare_gesture",
    "explore_modulation",
    "export_gesture",
    "get_synth_status_and_patch",
    "hold_beat_clocks",
    "learn_character",
    "list_presets",
    "listen",
    "play_midi_file",
    "play_spectrum",
    "play_trajectory",
    "rate_sound",
    "read_program_slot",
    "render_take",
    "replay_session",
    "replay_voice",
    "run_swarm",
    "search_chain",
    "search_patch",
    "search_propose",
    "set_note_swoop",
    "start_job",
    "verify_cords",
    "voice_to_patch",
    "voice_to_trajectory",
];

/// What is not true yet, one section per piece of work that closes it.
const KNOWN_GAPS: &[&[&str]] = &[
    // Window shell: the command palette that lists every tool.
    &["window_shell: no palette lists the tools"],
    // Window rewiring: each control calls its tool, and the window's direct engine calls go.
    &[
        "window_rewiring: apply_semantic_patch (panel macros: Init, Copy panel 1, Reset pitch) is not called through invoke",
        "window_rewiring: set_microtuning (temperament macro) is not called through invoke",
        "window_rewiring: hold_beating_drone (START on the Pulse page) is not called through invoke",
        "window_rewiring: undo_or_redo (Undo and Redo) is not called through invoke",
        "window_rewiring: load_preset (preset picker) is not called through invoke",
        "window_rewiring: save_preset (Save preset) is not called through invoke",
        "window_rewiring: play_factory_gesture (Cluster to Chord) is not called through invoke",
        "window_rewiring: suggest_patch_cables (a cord drawn between two jacks) is not called through invoke",
        "window_rewiring: unplug_cord (unplug at a jack) is not called through invoke",
        "window_rewiring: write_program_slot (WRITE) is not called through invoke",
        "window_rewiring: program_change (program buttons) is not called through invoke",
        "window_rewiring: pull_edit_buffer (PULL) is not called through invoke",
        "window_rewiring: send_edit_buffer (SEND) is not called through invoke",
        "window_rewiring: compare_with_stored (A/B) is not called through invoke",
        "window_rewiring: morph_xy (XY pad) is not called through invoke",
        "window_rewiring: capture_corner (Capture A to D) is not called through invoke",
        "window_rewiring: select_midi_port (port picker) is not called through invoke",
        "window_rewiring: set_speaker_saver (Speaker saver) is not called through invoke",
        "window_rewiring: run_policy (Stage's mode buttons) is not called through invoke",
        "window_rewiring: update_policy (SENSITIVITY and a running mode's own controls on Stage) is not called through invoke",
        "window_rewiring: capture_last (Keep last minute, Keep 60 s in the toolbar) is not called through invoke",
        "window_rewiring: get_settings (Settings window) is not called through invoke",
        "window_rewiring: set_settings (Settings window) is not called through invoke",
        "window_rewiring: list_audio_inputs (Settings window's input lists) is not called through invoke",
        "window_rewiring: record_session (start, stop, status) is not called through invoke",
        "window_rewiring: performances (list, save, open, export) is not called through invoke",
        "window_rewiring: scenes (list, save, recall, next, previous, rename, move, forget, bind, unbind, clock) is not called through invoke",
        "window_rewiring: looper (status, press, stop, undo, redo, clear, level, save, time_output) is not called through invoke",
        "window_rewiring: scenes.rs load_scene calls engine.write",
        "window_rewiring: scenes.rs stop_for_change calls engine.stop_and_panic",
        "window_rewiring: app.rs apply_cable_actions calls engine.write",
        "window_rewiring: app.rs choose_port calls engine.select_port",
        "window_rewiring: app.rs load_preset calls engine.play_trajectory",
        "window_rewiring: app.rs load_preset calls engine.write",
        "window_rewiring: app.rs macro_copy_panel_1 calls engine.write",
        "window_rewiring: app.rs macro_init_panels calls engine.write",
        "window_rewiring: app.rs macro_reset_pitch calls engine.write",
        "window_rewiring: app.rs macro_temperament calls engine.write",
        "window_rewiring: app.rs play_cluster_to_chord calls engine.play_trajectory",
        "window_rewiring: app.rs play_cluster_to_chord calls engine.write",
        "window_rewiring: app.rs pull calls engine.try_request_current_dump",
        "window_rewiring: app.rs save_preset calls engine.write",
        "window_rewiring: app.rs select_program calls engine.pick_program",
        "window_rewiring: app.rs send_program calls engine.send_current_dump",
        "window_rewiring: app.rs show_stored calls engine.write",
        "window_rewiring: app.rs toggle_speaker_saver calls engine.write",
        "window_rewiring: app.rs write_live calls engine.write",
        // Recovery is a window-only choice tied to this connection's last verified write.
        // Keep both entry points visible until the router has an equivalent restore action.
        "window_rewiring: app.rs review_program_write calls SlotWrite::restorable_backup",
        "window_rewiring: app.rs review_program_write calls SlotWrite::restore_on",
        "window_rewiring: app.rs review_program_write calls SlotWrite::start_on",
        "window_rewiring: sound_lab.rs sound_lab calls engine.write",
        "window_rewiring: sound_lab/discovery.rs perform_motion_if calls engine.play_lab_trajectory",
        "window_rewiring: sound_lab/find.rs change_find calls engine.try_lock_slot_write",
        "window_rewiring: sound_lab/find.rs change_find calls engine.write",
        "window_rewiring: propose_sound_idea (Sound Lab Invite reply) is not called through invoke",
        "window_rewiring: query_atlas (Sound Lab measured matches) is not called through invoke",
        "window_rewiring: explore_region (Sound Lab Measure) is not called through invoke",
        "window_rewiring: voice_to_gesture (Learn it under Say a recording) is not called through invoke",
        "window_rewiring: get_job (Sound Lab measurement progress) is not called through invoke",
        "window_rewiring: app.rs xy_window calls engine.write",
        "window_rewiring: measure (Check the sound) is not called through invoke",
        "window_rewiring: keep (the Keep window) is not called through invoke",
        "window_rewiring: keep.rs keep_or_let_go calls engine.write",
        "window_rewiring: keep.rs watch_block calls engine.write",
        "window_rewiring: keep.rs play_shown calls engine.play_trajectory",
    ],
];

/// Public modules of `ps3300-core` that no running code uses yet, each with what will use it.
const WAITING_MODULES: &[(&str, &str)] = &[
    ("spline", "the 1 ms lanes will play it: Package 4 in docs/hyper-modulation.md. No trajectory takes a lane yet"),
];

/// The most characters one tool may take in the list a client loads: its name, description,
/// schema and annotations, as compact JSON.
const TOOL_BUDGET: usize = 18_000;

/// The most characters a tool that is not in `TOOLS_BEFORE_THE_BUDGET` may take: enough for a
/// small clear tool, and a big one says in `OVER_BUDGET` why it is big.
const NEW_TOOL_BUDGET: usize = 2_500;

/// The tools held to `TOOL_BUDGET`: the ones the server had when `NEW_TOOL_BUDGET` was set. No
/// name joins this list. One leaves it when its tool goes. The number stays: a name added here without
/// a word would give that tool seven times the room.
const TOOLS_BEFORE_THE_BUDGET: [&str; 63] = [
    "acquire_control",
    "apply_semantic_patch",
    "audition_chord",
    "calibrate_tuning",
    "cancel_job",
    "capture_corner",
    "capture_last",
    "capture_voice",
    "compare_gesture",
    "compare_with_stored",
    "explore_modulation",
    "explore_region",
    "export_gesture",
    "get_job",
    "get_settings",
    "get_synth_status_and_patch",
    "hold_beat_clocks",
    "hold_beating_drone",
    "learn_character",
    "list_audio_inputs",
    "list_presets",
    "load_preset",
    "looper",
    "measure",
    "morph_xy",
    "play_factory_gesture",
    "play_midi_file",
    "play_spectrum",
    "play_trajectory",
    "program_change",
    "pull_edit_buffer",
    "query_atlas",
    "rate_sound",
    "read_program_slot",
    "record_session",
    "release_control",
    "render_take",
    "replay_session",
    "replay_voice",
    "run_policy",
    "run_swarm",
    "save_preset",
    "scenes",
    "search_chain",
    "search_patch",
    "search_propose",
    "select_midi_port",
    "send_edit_buffer",
    "set_microtuning",
    "set_note_swoop",
    "set_settings",
    "set_speaker_saver",
    "start_job",
    "stop_trajectory_and_panic",
    "suggest_patch_cables",
    "undo_or_redo",
    "unplug_cord",
    "update_policy",
    "verify_cords",
    "voice_to_gesture",
    "voice_to_patch",
    "voice_to_trajectory",
    "write_program_slot",
];

/// The most characters the whole list may take, every tool added up. The list is about 272,000
/// with the saved sentences; the rest is room for the played sounds, gestures, pins and
/// performances being built beside them. Like `KNOWN_GAP_COUNT`,
/// raising it is for a reviewer to question, and text worth its room may raise it in the change
/// that brings the text.
const LIST_BUDGET: usize = 290_000;

/// What a size fault says of raising a number.
const RAISING: &str = "Raising it in the same change is a normal step for text that is worth its room: say why in the commit message, and the owner decides in review";

/// The tools over their budget, each with a ceiling of its own, a little over the size it had when
/// it was listed so that an ordinary edit fits, and why it is let through. Lower the ceiling when
/// the tool shrinks, and take the row out when it fits.
const OVER_BUDGET: [(&str, usize, &str); 1] =
    [("run_policy", 66_000, "its schema spells out every part of a policy written by hand, the sentence and the gesture with it, for update_policy and replay_voice too, and has not been cut down yet")];

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `src` without its test module. A `#[cfg(test)]` on an item near the top of a file (a test-only
/// `mod` or `use`) is not the test module, so the cut is at the one followed by `mod tests`.
fn code_of(src: &str) -> &str {
    src.split_once("\n#[cfg(test)]\nmod tests").map_or(src, |(code, _)| code)
}

/// The window's source files, as (path under `app/`, what runs): app.rs, every file under `app/` at
/// any depth, and the three beside it that draw for the window. Only a file that is declared under
/// `#[cfg(test)]` is left out, whatever it is called, with the files under it.
fn window_files() -> Vec<(String, Running)> {
    let src = crate_dir().join("src");
    let mut paths = ["app.rs", "cables_ui.rs", "echo_ui.rs", "widgets.rs"].map(|name| src.join(name)).to_vec();
    paths.extend(rust_files(&src.join("app")));
    let files: Vec<(PathBuf, String)> = paths.into_iter().map(|p| (p.clone(), std::fs::read_to_string(p).unwrap())).collect();
    let tests: Vec<PathBuf> = files.iter().flat_map(|(path, text)| test_modules(text).into_iter().map(|m| path.with_extension("").join(m))).collect();
    files
        .into_iter()
        .filter(|(path, _)| !tests.iter().any(|t| path.with_extension("").starts_with(t)))
        .map(|(path, text)| {
            let name = path.strip_prefix(src.join("app")).or_else(|_| path.strip_prefix(&src)).unwrap();
            (name.to_string_lossy().into_owned(), running(&text))
        })
        .collect()
}

/// The function each byte offset of `code` lies in: the name after the last `fn ` before it.
fn enclosing_fn(code: &str, at: usize) -> &str {
    code[..at].rsplit("fn ").next().and_then(|rest| rest.split(['(', '<']).next()).unwrap_or("?").trim()
}

/// Every call of one of `methods` in the window, as (file, function, method), whatever holds what
/// it is called on. `self` is the window's own struct, which may have a method of the same name.
fn calls_of(files: &[(String, Running)], methods: &[&str]) -> BTreeSet<(String, String, String)> {
    let mut found = BTreeSet::new();
    for (file, Running { bare, .. }) in files {
        for m in methods {
            for (at, _) in method_calls(bare, m).into_iter().filter(|(_, on)| *on != "self") {
                found.insert((file.clone(), enclosing_fn(bare, at).to_string(), m.to_string()));
            }
        }
    }
    found
}

/// Every use of a name of the type `ty` in the window (`Engine::stop_all`), as (file, function,
/// name).
fn calls_by_type(files: &[(String, Running)], ty: &str) -> BTreeSet<(String, String, String)> {
    let mut found = BTreeSet::new();
    let path = format!("{ty}::");
    for (file, Running { bare, .. }) in files {
        for (at, _) in bare.match_indices(&path).filter(|(at, _)| !bare[..*at].ends_with(is_name)) {
            found.insert((file.clone(), enclosing_fn(bare, at).to_string(), first_name(&bare[at + path.len()..]).to_string()));
        }
    }
    found
}

/// Every direct engine call in the window that changes the synth, as (file, function, call).
fn direct_calls(files: &[(String, Running)]) -> BTreeSet<(String, String, String)> {
    let mut found: BTreeSet<_> = calls_of(files, MUTATORS).into_iter().map(|(file, function, m)| (file, function, format!("engine.{m}"))).collect();
    // Any call by the type's own name changes the synth or could: no control needs one.
    for ty in ["SlotWrite", "Engine"] {
        found.extend(calls_by_type(files, ty).into_iter().map(|(file, function, name)| (file, function, format!("{ty}::{name}"))));
    }
    found
}

/// Every call of one of the server's own `methods` in the window, on a value or by the type's name, and
/// of one of its functions in `SERVER_WORK`.
fn server_calls(files: &[(String, Running)], methods: &[&str]) -> BTreeSet<(String, String, String)> {
    let by_type = calls_by_type(files, "Ps3300McpServer").into_iter().filter(|(_, _, name)| methods.contains(&name.as_str()));
    let work = SERVER_WORK.iter().flat_map(|(module, function)| calls_by_type(files, module).into_iter().filter(move |(_, _, name)| name == function));
    calls_of(files, methods).into_iter().chain(by_type).chain(work).collect()
}

/// Every `invoke` call in the window: the literals each begins with, the tool's name first.
fn invoked(files: &[(String, Running)]) -> BTreeSet<Vec<&str>> {
    let calls = files.iter().flat_map(|(_, file)| file.bare.match_indices("invoke(").map(move |(at, name)| (file, at, at + name.len())));
    calls.filter(|(file, at, _)| !file.bare[..*at].ends_with(is_name)).map(|(file, _, open)| leading_literals(file, open)).collect()
}

/// Whether a call in `invoked` is this row's: its tool, and its value where a value stands, the
/// action first and then the kind for a tool that has both.
fn is_called(row: &Capability, manifest: &[Capability], invoked: &BTreeSet<Vec<&str>>) -> bool {
    let has_action = manifest.iter().any(|c| c.tool == row.tool && matches!(c.part, Part::Action(_)));
    invoked.iter().filter(|call| call.first() == Some(&row.tool)).any(|call| match row.part {
        Part::Whole => true,
        Part::Action(v) => call.get(1) == Some(&v),
        Part::Kind(v) => call.get(if has_action { 2 } else { 1 }) == Some(&v),
    })
}

/// A gap for each tool in `manifest` with a control that does not call it: the control, or the
/// actions and kinds that are not called, so a tool wired in part still has its gap.
fn unwired(manifest: &[Capability], files: &[(String, Running)]) -> Vec<String> {
    let invoked = invoked(files);
    let mut controls: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for c in manifest {
        if let Window::Bespoke(control) = c.window
            && !is_called(c, manifest, &invoked)
        {
            controls.entry(c.tool).or_default().push(c.part.field_and_value().map_or(control, |(_, value)| value));
        }
    }
    controls.into_iter().map(|(tool, controls)| format!("window_rewiring: {tool} ({}) is not called through invoke", controls.join(", "))).collect()
}

/// Every method of the server the window can call, but for the ones that only hand out a part.
fn server_methods() -> Vec<String> {
    let methods = rust_files(&crate_dir().join("../ps3300-mcp/src")).into_iter().flat_map(|p| public_methods(&running(&std::fs::read_to_string(p).unwrap()).bare, "Ps3300McpServer"));
    methods.filter(|m| !SERVER_PARTS.contains(&m.as_str())).collect()
}

/// What is wrong with the server calls found in the window: one `ALLOWED_SERVER` does not have,
/// one it has that is gone, and one that does the work of a tool with no gap in `gaps`.
fn server_faults(calls: &BTreeSet<(String, String, String)>, gaps: &BTreeSet<String>) -> Vec<String> {
    let is = |(file, function, method, _, _): &(&str, &str, &str, &str, &str), call: &(String, String, String)| *file == call.0 && *function == call.1 && *method == call.2;
    let mut faults = Vec::new();
    for call @ (file, function, method) in calls {
        match ALLOWED_SERVER.iter().find(|a| is(a, call)) {
            None => faults.push(format!(
                "{file} {function} calls the server's {method}, which goes round the router: call the tool through invoke, or list the call in ALLOWED_SERVER with its tool and why"
            )),
            Some((_, _, _, tool, _)) if !tool.is_empty() && !gaps.iter().any(|g| g.starts_with(&format!("window_rewiring: {tool} ("))) => faults.push(format!(
                "{file} {function} does {tool}'s work through the server's {method}, and no gap says so: call the tool through invoke there too, or give it a Bespoke row and list its gap"
            )),
            Some(_) => {}
        }
    }
    let gone = ALLOWED_SERVER.iter().filter(|a| !calls.iter().any(|call| is(a, call)));
    faults.extend(gone.map(|(file, function, method, _, _)| format!("{file} {function} no longer calls {method}, so take it out of ALLOWED_SERVER")));
    faults
}

/// The public engine `methods` that no list here has or that two have, and the listed ones that
/// are gone.
fn engine_list_faults(methods: &[String]) -> Vec<String> {
    let mut faults = Vec::new();
    for m in methods {
        match (MUTATORS.contains(&m.as_str()), READERS.contains(&m.as_str())) {
            (false, false) => faults.push(format!("Engine::{m} is in no list: put it in MUTATORS if it changes the synth or what the engine holds of it, else in READERS")),
            (true, true) => faults.push(format!("Engine::{m} is in MUTATORS and in READERS: keep one")),
            _ => {}
        }
    }
    let gone = MUTATORS.iter().chain(READERS).filter(|m| !methods.iter().any(|have| have == *m));
    faults.extend(gone.map(|m| format!("Engine has no public method {m}: take it out of its list")));
    faults
}

/// Where the rows of `manifest` that lean on the palette differ from `PALETTE_ROWS`.
fn palette_faults(manifest: &[Capability]) -> Vec<String> {
    let leaning: BTreeSet<String> = manifest
        .iter()
        .filter(|c| c.window == Window::Palette)
        .map(|c| c.part.field_and_value().map_or_else(|| c.tool.to_string(), |(field, value)| format!("{} {field} {value}", c.tool)))
        .collect();
    let pinned: BTreeSet<String> = PALETTE_ROWS.iter().map(|r| r.to_string()).collect();
    let mut faults: Vec<String> = leaning
        .difference(&pinned)
        .map(|r| format!("{r} says Palette and the window has none, so no person reaches it: give it a control, or list it in PALETTE_ROWS"))
        .collect();
    faults.extend(pinned.difference(&leaning).map(|r| format!("{r} no longer says Palette, so take it out of PALETTE_ROWS")));
    faults
}

/// The fields of main.rs's `Cli`, each a command line flag, in order; a field clap skips or
/// reads as a subcommand is not a flag.
fn cli_flags() -> Vec<String> {
    let main = std::fs::read_to_string(crate_dir().join("src/main.rs")).unwrap();
    let body = main.split_once("\nstruct Cli {\n").map(|(_, rest)| rest).and_then(|rest| rest.split_once("\n}\n")).map(|(body, _)| body).expect("main.rs has struct Cli");
    let (mut flags, mut not_a_flag) = (Vec::new(), false);
    for line in body.lines().map(str::trim) {
        if line.starts_with("#[") {
            not_a_flag |= line.contains("skip") || line.contains("subcommand");
        } else if let Some((field, _)) = line.trim_start_matches("pub ").split_once(": ")
            && !field.is_empty()
            && field.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            if !not_a_flag {
                flags.push(field.to_string());
            }
            not_a_flag = false;
        }
    }
    flags
}

/// Whether settings.rs keeps `flag`: a field of that name, or a field whose doc names the flag
/// as it is typed (`--midi-port`), for a setting named otherwise.
fn has_setting(settings: &str, flag: &str) -> bool {
    if settings.contains(&format!("pub {flag}:")) {
        return true;
    }
    let typed = format!("--{}", flag.replace('_', "-"));
    let lines: Vec<&str> = settings.lines().map(str::trim).collect();
    lines.iter().enumerate().any(|(i, line)| {
        line.starts_with("///")
            && line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).any(|word| word == typed)
            && lines[i + 1..].iter().find(|l| !l.starts_with("///") && !l.starts_with("#[")).is_some_and(|l| l.starts_with("pub ") && l.contains(':'))
    })
}

/// Whether the window lists the server's tools, which is what its palette will be.
fn has_palette(files: &[(String, Running)]) -> bool {
    files.iter().any(|(_, file)| file.bare.contains("tool_definitions()"))
}

/// Every gap the tree has now, worded as `KNOWN_GAPS` words them.
fn gaps() -> BTreeSet<String> {
    let mut gaps = BTreeSet::new();
    let files = window_files();

    // Settings.
    let settings = std::fs::read_to_string(crate_dir().join("../ps3300-core/src/settings.rs")).unwrap_or_default();
    for flag in cli_flags() {
        if !STARTUP_ONLY.iter().any(|(f, _)| *f == flag) && !has_setting(code_of(&settings), &flag) {
            gaps.insert(format!("settings: --{} has no setting", flag.replace('_', "-")));
        }
    }

    // Command line.
    let cli = std::fs::read_to_string(crate_dir().join("src/cli_call.rs")).unwrap_or_default();
    if !cli.contains("\"call\"") {
        gaps.insert("command_line: no call verb".to_string());
    }
    for c in MANIFEST {
        if let Cli::Alias(alias) = c.cli
            && !cli.contains(&format!("\"{alias}\""))
        {
            gaps.insert(format!("command_line: alias {alias} is not wired"));
        }
    }

    // Window shell.
    if !has_palette(&files) {
        gaps.insert("window_shell: no palette lists the tools".to_string());
    }

    // Window rewiring.
    gaps.extend(unwired(MANIFEST, &files));
    for (file, function, call) in direct_calls(&files) {
        if !ALLOWED_DIRECT.iter().any(|(f, func, m, _)| *f == file && *func == function && call.strip_prefix("engine.") == Some(m)) {
            gaps.insert(format!("window_rewiring: {file} {function} calls {call}"));
        }
    }
    gaps
}

/// Where the gaps found differ from the `known` list and the `count` beside it.
fn gap_faults(found: &BTreeSet<String>, known: &[&str], count: usize) -> Vec<String> {
    let listed: BTreeSet<String> = known.iter().map(|g| g.to_string()).collect();
    let mut faults: Vec<String> = found.difference(&listed).map(|g| format!("not in KNOWN_GAPS: {g}")).collect();
    faults.extend(listed.difference(found).map(|g| format!("closed, so take it out of KNOWN_GAPS: {g}")));
    if listed.len() != known.len() {
        faults.push("KNOWN_GAPS lists a gap twice".to_string());
    }
    if known.len() != count {
        faults.push(format!("KNOWN_GAPS holds {} gaps and KNOWN_GAP_COUNT says {count}", known.len()));
    }
    faults
}

/// The items `rest` begins with: those of a `{a::b, c}` group, or the one path that stands there.
fn path_items(rest: &str) -> Vec<&str> {
    let Some(group) = rest.strip_prefix('{') else { return vec![rest] };
    let (mut depth, mut from, mut items) = (0, 0, Vec::new());
    for (at, c) in group.char_indices() {
        match c {
            '{' => depth += 1,
            ',' | '}' if depth == 0 => {
                items.push(group[from..at].trim_start());
                from = at + 1;
                if c == '}' {
                    break;
                }
            }
            '}' => depth -= 1,
            _ => {}
        }
    }
    items
}

/// The identifier `path` begins with.
fn first_name(path: &str) -> &str {
    path.split(|c: char| !is_name(c)).next().unwrap_or("")
}

/// The names `code` takes straight from `root` (`ps3300_core::`, `crate::`), in a `use` or in
/// place. A `pub use` only passes a name on, so it takes none.
fn names_from<'a>(code: &'a str, root: &str) -> BTreeSet<&'a str> {
    let takes = |at: usize| !code[..at].ends_with(is_name) && !code[..at].trim_end_matches("::").trim_end().ends_with("pub use");
    let starts = code.match_indices(root).filter(|(at, _)| takes(*at));
    starts.flat_map(|(at, _)| path_items(&code[at + root.len()..])).map(first_name).collect()
}

/// The names `code`, a file of another crate, takes from the core crate, under its own name or one
/// the file gives it: `use ps3300_core as core`, `use ps3300_core::{self as core}`.
fn names_from_core(code: &str) -> BTreeSet<&str> {
    let renamed = ["ps3300_core as ", "ps3300_core::{self as "].into_iter().flat_map(|given| {
        code.match_indices(given).filter(|(at, _)| !code[..*at].ends_with(is_name)).map(move |(at, _)| first_name(&code[at + given.len()..]))
    });
    let roots: BTreeSet<&str> = renamed.filter(|name| !["", "_"].contains(name)).chain(["ps3300_core"]).collect();
    roots.into_iter().flat_map(|root| names_from(code, &format!("{root}::"))).collect()
}

/// The public modules of `core_lib`, the core crate's lib.rs, that no running code reaches.
/// `core` is the crate's other files as (module, code) and `others` the code of every other
/// crate, both as [`Running::bare`].
///
/// A module is reached from another crate, or from a core module that is itself reached, by its
/// own name or by a name lib.rs re-exports from it. The re-export alone is not a use.
fn unused_modules(core_lib: &str, core: &[(String, String)], others: &[String]) -> BTreeSet<String> {
    let lib = running(core_lib).bare;
    let modules: BTreeSet<&str> = lib.lines().filter_map(|l| l.strip_prefix("pub mod ")).map(first_name).collect();
    let mut home: BTreeMap<&str, &str> = BTreeMap::new();
    for export in lib.split("pub use ").skip(1) {
        let (module, items) = export.split_once("::").expect("a re-export names its module");
        home.extend(path_items(items).into_iter().map(|item| (first_name(item), module)));
    }
    let of = |names: BTreeSet<&str>| -> BTreeSet<String> {
        names.into_iter().filter_map(|n| modules.get(n).or_else(|| home.get(n))).map(|m| m.to_string()).collect()
    };
    let mut reached: BTreeSet<String> = others.iter().flat_map(|code| of(names_from_core(code))).collect();
    loop {
        let before = reached.len();
        for (_, code) in core.iter().filter(|(module, _)| reached.contains(module)).collect::<Vec<_>>() {
            let more: Vec<String> = ["crate::", "super::"].iter().flat_map(|root| of(names_from(code, root))).collect();
            reached.extend(more);
        }
        if reached.len() == before {
            break;
        }
    }
    modules.into_iter().map(str::to_string).filter(|m| !reached.contains(m)).collect()
}

/// What the module check reads from this tree: the core crate's lib.rs, its other files as
/// (module, running code), and the running code of every other crate. A file that is a test-only
/// module of its crate is left out.
fn core_and_its_users() -> (String, Vec<(String, String)>, Vec<String>) {
    let (mut lib, mut core, mut others) = (String::new(), Vec::new(), Vec::new());
    for krate in std::fs::read_dir(crate_dir().join("..")).unwrap().map(|e| e.unwrap().path().join("src")).filter(|p| p.is_dir()) {
        let files: Vec<(PathBuf, String)> = rust_files(&krate).into_iter().map(|p| (p.clone(), std::fs::read_to_string(p).unwrap())).collect();
        let all: String = files.iter().map(|(_, text)| text.as_str()).collect();
        for (path, text) in &files {
            let stem = path.file_stem().unwrap().to_string_lossy();
            if all.contains(&format!("#[cfg(test)]\nmod {stem};")) {
                continue;
            }
            if !krate.ends_with("ps3300-core/src") {
                others.push(running(text).bare);
            } else if stem == "lib" {
                lib = text.clone();
            } else {
                // `scale.rs` and `scale/any.rs` are both the module `scale`.
                let module = path.strip_prefix(&krate).unwrap().with_extension("").iter().next().unwrap().to_string_lossy().into_owned();
                core.push((module, running(text).bare));
            }
        }
    }
    (lib, core, others)
}

/// Where the unused modules differ from the `waiting` list.
fn module_faults(unused: &BTreeSet<String>, waiting: &[(&str, &str)]) -> Vec<String> {
    let listed: BTreeSet<String> = waiting.iter().map(|(m, _)| m.to_string()).collect();
    let unseen = |m: &String| {
        format!(
            "no running code is seen to use ps3300_core::{m}: use it, or say in WAITING_MODULES what will. If code does use it, name it there in full, \
             as ps3300_core::{m}: this check follows neither a glob nor a name another crate passes on"
        )
    };
    let mut faults: Vec<String> = unused.difference(&listed).map(unseen).collect();
    faults.extend(listed.difference(unused).map(|m| format!("ps3300_core::{m} is used or gone, so take it out of WAITING_MODULES")));
    faults
}

/// The most characters `tool` may take, unless it is let through.
fn budget_of(tool: &str) -> usize {
    if TOOLS_BEFORE_THE_BUDGET.contains(&tool) { TOOL_BUDGET } else { NEW_TOOL_BUDGET }
}

/// Where the tools, each with its size, go past the budget for one tool, for one let through
/// (`over`), or for the whole list.
fn budget_faults(sizes: &[(String, usize)], over: &[(&str, usize, &str)]) -> Vec<String> {
    let mut faults = Vec::new();
    for (tool, size) in sizes {
        let budget = budget_of(tool);
        match over.iter().find(|(t, _, _)| t == tool) {
            None if *size > budget => faults.push(format!(
                "{tool} takes {size} characters, over the {budget} for {}: shorten its description or its schema, or list it in OVER_BUDGET with why",
                if budget == NEW_TOOL_BUDGET { "a new tool" } else { "one tool" }
            )),
            Some((_, ceiling, _)) if size > ceiling => faults.push(format!("{tool} takes {size} characters, over its own ceiling of {ceiling}: shorten it, or raise its ceiling in OVER_BUDGET. {RAISING}")),
            Some(_) if *size <= budget => faults.push(format!("{tool} fits at {size} characters, so take it out of OVER_BUDGET")),
            _ => {}
        }
    }
    faults.extend(over.iter().filter(|(t, _, _)| !sizes.iter().any(|(tool, _)| tool == t)).map(|(t, _, _)| format!("{t} is in OVER_BUDGET and is no tool")));
    let whole: usize = sizes.iter().map(|(_, size)| size).sum();
    if whole > LIST_BUDGET {
        faults.push(format!("the tool list takes {whole} characters, over {LIST_BUDGET}: shorten what was added, or another tool, or raise LIST_BUDGET. {RAISING}"));
    }
    faults
}

/// Every tool's size in the list a client loads, in characters of compact JSON.
fn tool_sizes() -> Vec<(String, usize)> {
    Ps3300McpServer::tool_definitions().iter().map(|t| (t.name.to_string(), serde_json::to_string(t).unwrap().chars().count())).collect()
}

/// Every tool with its own input schema.
fn tools_and_schemas() -> Vec<(String, Map<String, Value>)> {
    Ps3300McpServer::tool_definitions()
        .iter()
        .map(|t| (t.name.to_string(), (*Ps3300McpServer::full_input_schema(&t.name).expect("every tool has a schema")).clone()))
        .collect()
}

/// The manifest has one row per tool the server registers, or per action or kind of it, and no
/// other. An action and a kind added to the server's own schemas each fail until they have one.
/// Seen failing with the rows compared by tool name alone: the planted action went unseen.
#[test]
fn every_tool_action_and_kind_has_one_row_in_the_manifest() {
    let mut tools = tools_and_schemas();
    assert_eq!(row_faults(MANIFEST, &tools), Vec::<String>::new());

    let schema = |tools: &mut Vec<(String, Map<String, Value>)>, tool: &str| tools.iter().position(|(t, _)| t == tool).unwrap();
    let scenes = schema(&mut tools, "scenes");
    tools[scenes].1["$defs"]["SceneAction"]["enum"].as_array_mut().expect("SceneAction is an enum").push(json!("shuffle"));
    let faults = row_faults(MANIFEST, &tools);
    assert!(faults.len() == 1 && faults[0].starts_with("scenes action shuffle has no row"), "{faults:?}");

    let looper = schema(&mut tools, "looper");
    tools[looper].1["properties"]["kind"] = json!({ "type": "string", "enum": ["tape"] });
    let faults = row_faults(MANIFEST, &tools);
    assert!(faults.len() == 2 && faults[0].starts_with("looper kind tape has no row"), "{faults:?}");
}

/// Every alias names a tool, no two tools share one, every exemption says why, and the exempt
/// sets are the ones pinned here.
#[test]
fn every_alias_names_a_tool_and_every_exemption_says_why() {
    let mut aliases = BTreeSet::new();
    let (mut window_exempt, mut cli_exempt) = (Vec::new(), Vec::new());
    for c in MANIFEST {
        if let Cli::Alias(a) = c.cli {
            assert!(aliases.insert(a), "alias {a} names two tools");
            assert!(!a.is_empty() && a.chars().all(|ch| ch.is_ascii_lowercase()), "alias {a:?} is one lowercase word");
        }
        if let Window::Exempt(why) = c.window {
            assert!(why.len() > 20, "{}'s window exemption gives no reason", c.tool);
            window_exempt.push(c.tool);
        }
        if let Cli::Exempt(why) = c.cli {
            assert!(why.len() > 20, "{}'s command line exemption gives no reason", c.tool);
            cli_exempt.push(c.tool);
        }
        if let Window::Bespoke(control) = c.window {
            assert!(!control.is_empty(), "{} names no window control", c.tool);
        }
    }
    window_exempt.sort_unstable();
    cli_exempt.sort_unstable();
    assert_eq!(window_exempt, WINDOW_EXEMPT, "the window's exempt tools changed");
    assert_eq!(cli_exempt, CLI_EXEMPT, "the command line's exempt tools changed");
    for (file, function, method, why) in ALLOWED_DIRECT {
        assert!(MUTATORS.contains(method) && why.len() > 20, "{file} {function} {method}");
    }
}

/// The window and the command line reach the tools as the manifest says, but for the gaps
/// `KNOWN_GAPS` lists. Seen failing on this tree with `KNOWN_GAPS` emptied: every gap above was
/// named.
#[test]
fn the_window_and_the_command_line_reach_the_tools_as_the_manifest_says() {
    let known: Vec<&str> = KNOWN_GAPS.iter().flat_map(|section| section.iter().copied()).collect();
    let faults = gap_faults(&gaps(), &known, KNOWN_GAP_COUNT);
    assert!(faults.is_empty(), "{faults:#?}");
}

/// One gap more than the count says fails even when the list names it, and so does a closed gap
/// whose count was left. Seen failing with the count left out of `gap_faults`.
#[test]
fn a_gap_added_to_the_list_alone_fails() {
    let found = |gaps: &[&str]| -> BTreeSet<String> { gaps.iter().map(|g| g.to_string()).collect() };
    let mut known: Vec<&str> = KNOWN_GAPS.iter().flat_map(|section| section.iter().copied()).collect();
    assert_eq!(gap_faults(&found(&known), &known, KNOWN_GAP_COUNT), Vec::<String>::new());
    known.push("window_rewiring: planted (a new button) is not called through invoke");
    let faults = gap_faults(&found(&known), &known, KNOWN_GAP_COUNT);
    assert!(faults.len() == 1 && faults[0].contains("KNOWN_GAP_COUNT says"), "{faults:?}");
    known.truncate(KNOWN_GAP_COUNT - 1);
    let faults = gap_faults(&found(&known), &known, KNOWN_GAP_COUNT);
    assert!(faults.len() == 1 && faults[0].contains("KNOWN_GAP_COUNT says"), "{faults:?}");
}

/// Every public module of the core crate is used by code that runs, but for the ones
/// `WAITING_MODULES` lists with what will use them. Silent XY uses the morph module for corner weights.
#[test]
fn every_core_module_is_used_or_waits_for_something_named() {
    let (lib, core, others) = core_and_its_users();
    let faults = module_faults(&unused_modules(&lib, &core, &others), WAITING_MODULES);
    assert!(faults.is_empty(), "{faults:#?}");
    for (module, why) in WAITING_MODULES {
        assert!(why.len() > 20, "{module} waits for nothing named");
    }

    // Planted in this tree: a module nothing uses, one only the first uses, and one lib.rs
    // re-exports a name from.
    let lib = format!("{lib}pub mod planted;\npub mod under;\npub mod shown;\npub use shown::{{Unseen, Seen}};\n");
    let mut core = core;
    core.push(("planted".into(), "use crate::under::Thing;\n".into()));
    core.push(("under".into(), "pub struct Thing;\n".into()));
    core.push(("shown".into(), "pub struct Seen;\n".into()));
    let waits = |others: &[String]| unused_modules(&lib, &core, others).into_iter().filter(|m| !WAITING_MODULES.iter().any(|(name, _)| name == m)).collect::<Vec<_>>();
    assert_eq!(waits(&others), ["planted", "shown", "under"]);
    let mut used = others.clone();
    used.push(running("use ps3300_core::{\n    planted::{A, B},\n    Seen,\n};\n").bare);
    assert_eq!(waits(&used), Vec::<String>::new());
}

/// The module check reads code that runs: a use in a comment, a doc link, a test module or a
/// test-only item is none, and the code after a test-only item still counts.
#[test]
fn a_use_in_a_test_or_a_comment_is_no_use() {
    let src = "/// See [`ps3300_core::in_doc`].\nfn a() {} // ps3300_core::in_comment\n#[cfg(test)]\nuse ps3300_core::in_test_use;\n\
               impl B {\n    #[cfg(test)]\n    #[allow(unused)]\n    fn t() {\n        if x {\n            ps3300_core::in_test_fn::f();\n        }\n    }\n\n    fn r() {\n        \
               let y = ps3300_core::in_place::g();\n    }\n}\nuse my_ps3300_core::elsewhere;\n\n#[cfg(test)]\nmod tests {\n    use ps3300_core::in_tests;\n}\n";
    assert_eq!(names_from_core(&running(src).bare).into_iter().collect::<Vec<_>>(), ["in_place"]);

    // Each of these alone names the module and uses nothing of it.
    for unused in [
        "pub use ps3300_core::stray;",
        "pub use ::ps3300_core::{stray, stray::Thing};",
        "#[cfg(test)] use ps3300_core::stray as _;",
        "#[cfg(test)]\nuse ps3300_core::{\n    stray::{A, B},\n    stray,\n};",
        "pub const HINT: &str = \"see ps3300_core::stray\";",
        "const RAW: &str = r#\"a \" and ps3300_core::stray\"#;",
        "const ESCAPED: &str = \"\\\" ps3300_core::stray\";",
        "const N: u32 = MAX_DURATION_MS; //ps3300_core::stray",
        "/* a /* ps3300_core::a */ ps3300_core::stray */",
        "#[cfg(test)]\nmod more_tests {\n    const C: char = '}';\n    use ps3300_core::stray;\n}",
        "struct S {\n    #[cfg(test)]\n    a: ps3300_core::stray::A,\n    #[cfg(test)]\n    b: ps3300_core::stray::B\n}",
        "use my_ps3300_core as core;\nuse core::stray::A;",
    ] {
        assert!(names_from_core(&running(unused).bare).is_empty(), "{unused}");
    }
}

/// A use counts under whatever name the file gives the crate, and beside a test-only item, a
/// comment or a literal that leaves the scan nothing to stop at. Seen failing with the renames
/// not followed, and with the end of a test-only item looked for in the file as written.
#[test]
fn a_use_beside_what_is_left_out_still_counts() {
    for used in [
        "use ps3300_core as core;\nuse core::swarm::{A, B};",
        "use ps3300_core::{self as core, codec};\nfn f() { core::swarm::g() }",
        "#[cfg(test)]\nuse ps3300_core::hardware as _; // for the tests\nuse ps3300_core::swarm::{A, B};",
        "#[cfg(test)] use ps3300_core::hardware as _;\nuse ps3300_core::swarm::A;",
        "#[cfg(test)]\nconst OPEN: &str = \"{\";\nuse ps3300_core::swarm::A;",
        "struct S {\n    #[cfg(test)]\n    a: u8, // one\n    b: ps3300_core::swarm::A,\n}",
        "struct S {\n    #[cfg(test)]\n    a: u8\n}\nuse ps3300_core::swarm::A;",
        "fn f<'a>(x: &'a str) -> char { '\"' }\nuse ps3300_core::swarm::A;",
        "const URL: &str = \"http://here\"; use ps3300_core::swarm::A;",
        "const C: [char; 2] = ['\\'', '\\\\']; use ps3300_core::swarm::A;",
        "pub(crate) use ps3300_core::swarm::A;",
    ] {
        assert!(names_from_core(&running(used).bare).contains("swarm"), "{used}");
    }
}

/// The tool list a client loads stays inside its budget: each tool, a new one inside a smaller
/// budget, each one let through under a ceiling of its own, and the whole list. Seen failing with
/// `OVER_BUDGET` emptied, which named run_policy, and with a new tool held to `TOOL_BUDGET`.
#[test]
fn the_tool_list_stays_inside_its_character_budget() {
    let sizes = tool_sizes();
    let faults = budget_faults(&sizes, &OVER_BUDGET);
    assert!(faults.is_empty(), "{faults:#?}");
    for (tool, ceiling, why) in OVER_BUDGET {
        assert!(ceiling > budget_of(tool) && why.len() > 20, "{tool} is let through for no reason given");
    }
    for tool in TOOLS_BEFORE_THE_BUDGET {
        assert!(sizes.iter().any(|(t, _)| t == tool), "{tool} is gone, so take it out of TOOLS_BEFORE_THE_BUDGET");
    }

    let one = |tool: &str, size: usize| vec![(tool.to_string(), size)];
    let over = [("measure", 20_000, "a planted row")];
    let first = |sizes: &[(String, usize)]| budget_faults(sizes, &over).into_iter().find(|f| !f.contains("is no tool")).unwrap_or_default();
    assert_eq!(first(&one("looper", TOOL_BUDGET)), "");
    assert!(first(&one("looper", TOOL_BUDGET + 1)).starts_with("looper takes 18001 characters, over the 18000 for one tool"));
    assert_eq!(first(&one("planted", NEW_TOOL_BUDGET)), "");
    assert!(first(&one("planted", NEW_TOOL_BUDGET + 1)).starts_with("planted takes 2501 characters, over the 2500 for a new tool"));
    assert_eq!(first(&one("measure", 20_000)), "");
    let grown = first(&one("measure", 20_001));
    assert!(grown.contains("over its own ceiling of 20000") && grown.ends_with(RAISING), "{grown}");
    assert!(first(&one("measure", TOOL_BUDGET)).contains("take it out of OVER_BUDGET"));
    assert!(budget_faults(&one("looper", 1), &over).iter().any(|f| f.contains("measure is in OVER_BUDGET and is no tool")));
    let full: Vec<(String, usize)> = (0..LIST_BUDGET / 2_000).map(|i| (format!("t{i}"), 2_000)).chain(one("last", LIST_BUDGET % 2_000)).collect();
    assert_eq!(first(&full), "");
    let grown = first(&[full, one("more", 1)].concat());
    assert!(grown.starts_with(&format!("the tool list takes {} characters", LIST_BUDGET + 1)) && grown.ends_with(RAISING), "{grown}");
}

/// Every flag kept as a flag is one main.rs has, with a reason; the scan reads every flag of
/// `Cli`; and a setting counts whether it is named as its flag or names the flag in its doc.
/// Seen failing with the old fixed list of eight preference flags in place of the scan of
/// `Cli`: "--mcp_stdio is kept as a flag but main.rs has no such flag", while
/// `the_window_and_the_command_line_reach_the_tools_as_the_manifest_says` found --port, --tools
/// and --no-audio-hub never asked for a setting.
#[test]
fn every_flag_is_a_way_to_run_or_a_setting() {
    let flags = cli_flags();
    for (flag, why) in STARTUP_ONLY {
        assert!(flags.iter().any(|f| f == flag), "--{flag} is kept as a flag but main.rs has no such flag");
        assert!(why.len() > 20, "--{flag} says no reason");
    }
    for flag in ["port", "tools", "no_audio_hub", "midi_port", "mic_channel"] {
        assert!(flags.iter().any(|f| f == flag), "the scan of Cli missed --{flag}: {flags:?}");
    }
    assert!(!flags.iter().any(|f| f == "profile"), "a field clap skips is not a flag");
    let settings = "pub struct Settings {\n    /// The port, which `--midi-port` overrides for one run.\n    #[serde(default)]\n    pub port_name: Option<String>,\n    pub global_channel: u8,\n}\n";
    assert!(has_setting(settings, "midi_port") && has_setting(settings, "global_channel"));
    assert!(!has_setting(settings, "mic_input") && !has_setting(settings, "midi"), "only a field or a field's doc counts, the whole flag");
}

/// Sharing engine state and routing the window through invoke are independent.
/// The latter stays in KNOWN_GAPS. The window's safety tests exercise both handovers.
#[test]
fn compare_with_stored_says_whether_the_window_s_button_shares_its_compare() {
    let window = window_files();
    let panel = std::fs::read_to_string(crate_dir().join("../ps3300-mcp/src/panel_tools.rs")).unwrap();
    let tool = [("panel_tools.rs".to_string(), running(&panel))];
    let uses_shared_state = |files: &[(String, Running)], entry: &str| {
        calls_of(files, &["show_stored"]).iter().any(|(_, caller, _)| caller == entry)
    };
    assert!(uses_shared_state(&tool, "compare_with_stored"), "the tool must use the engine's A/B state");
    let routed = invoked(&window).iter().any(|call| call.first() == Some(&"compare_with_stored"));
    assert!(routed || uses_shared_state(&window, "show_stored"), "the button must use the same comparison");
    let guide = ps3300_mcp::knowledge::acoustic_guide();
    assert!(guide.contains("compare_with_stored"), "the guide serves compare_with_stored's details");
    assert!(guide.contains("The window and all sessions share one A/B comparison."));
    assert!(!guide.contains("the A/B button in the window keeps its own"));
}

/// The scan finds a direct call where one is written, so a gap cannot pass unseen through a
/// scan that reads nothing.
#[test]
fn the_scan_sees_a_direct_call() {
    for (body, call) in [
        ("let _ = self.engine.try_request_current_dump();", "engine.try_request_current_dump"),
        ("let _ = self.engine.verify_probe_image(route);", "engine.verify_probe_image"),
        ("e.send_exact_edit(edit);", "engine.send_exact_edit"),
        ("self.engine.set_global_channel(3);", "engine.set_global_channel"),
        ("self.engine.reconnect_port();", "engine.reconnect_port"),
        ("self.engine\n            .set_demo(None);", "engine.set_demo"),
        ("let e = self.engine.clone(); e.write(|s| s.undo());", "engine.write"),
        ("Engine::stop_all(WAIT);", "Engine::stop_all"),
        ("SlotWrite::start(a, b);", "SlotWrite::start"),
    ] {
        let calls = direct_calls(&window(&format!("impl A {{\n    fn pull(&mut self) {{\n        {body}\n    }}\n}}\n")));
        assert_eq!(calls.into_iter().collect::<Vec<_>>(), [("app.rs".to_string(), "pull".to_string(), call.to_string())], "{body}");
    }
    assert!(direct_calls(&window("fn a(&self) {\n    self.write(b); // self.engine.write(b)\n}\n")).is_empty());
    assert!(Path::new(&crate_dir().join("src/app.rs")).exists());
    assert!(direct_calls(&window_files()).len() > 10, "the window's own calls were read");
}

/// `src` as the window's one file.
fn window(src: &str) -> Vec<(String, Running)> {
    vec![("app.rs".to_string(), running(src))]
}

/// Every public method of the engine is in the list of those that change something or in the list
/// of those that do not, so a new one cannot be called from the window unseen. Seen failing with
/// the lists as they were before, which left out set_global_channel.
#[test]
fn every_engine_method_is_listed_as_one_that_changes_something_or_does_not() {
    let src = crate_dir().join("../ps3300-midi/src");
    let mut paths = vec![src.join("engine.rs")];
    paths.extend(std::fs::read_dir(src.join("engine")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "rs")));
    paths.sort();
    let mut methods = Vec::new();
    for path in paths {
        let engine = std::fs::read_to_string(path).unwrap();
        methods.extend(public_methods(&running(code_of(&engine)).bare, "Engine"));
    }
    let faults = engine_list_faults(&methods);
    assert!(faults.is_empty(), "{faults:#?}");
    methods.push("planted".into());
    let faults = engine_list_faults(&methods);
    assert!(faults.len() == 1 && faults[0].starts_with("Engine::planted is in no list"), "{faults:?}");

    let src = "\nimpl E {\n    pub fn a(self: &Arc<Self>) {}\n    pub fn b(mut self) -> Self {}\n    pub fn c(x: u8) {}\n    pub(crate) fn d(&self) {}\n    \
               // pub fn e(&self) {}\n    pub async fn f(\n        &self,\n    ) {}\n}\n";
    let read: BTreeSet<String> = public_methods(&running(src).bare, "E").into_iter().collect();
    assert_eq!(read.into_iter().collect::<Vec<_>>(), ["a", "b", "f"]);
}

/// The window calls the server's own methods only where `ALLOWED_SERVER` says, and one that does
/// a tool's work has that tool's gap in the list. Seen failing with capture_last and update_policy
/// said to be on the palette, and with their gaps taken out. Seen failing on the calls in find.rs,
/// turned.rs and idea.rs once every file under `app/` was read, where a list had named four.
#[test]
fn the_window_goes_round_the_router_only_where_a_gap_says_so() {
    let methods = server_methods();
    let methods: Vec<&str> = methods.iter().map(String::as_str).collect();
    let mut calls = server_calls(&window_files(), &methods);
    let mut gaps = gaps();
    let faults = server_faults(&calls, &gaps);
    assert!(faults.is_empty(), "{faults:#?}");
    for &(file, function, method, _, why) in ALLOWED_SERVER {
        let is_there = methods.contains(&method) || SERVER_WORK.iter().any(|(_, work)| *work == method);
        assert!(is_there && why.len() > 3, "{file} {function} {method}");
    }

    for call in ["self.server.as_ref()?.window_record(&name, true);", "Ps3300McpServer::window_record(server, &name, true);"] {
        let found = server_calls(&window(&format!("fn quick(&self) {{\n    {call}\n}}\n")), &methods);
        assert_eq!(found.iter().map(|(_, _, method)| method.as_str()).collect::<Vec<_>>(), ["window_record"], "{call}");
        calls.extend(found);
    }
    gaps.retain(|g| !g.contains(": capture_last ("));
    let faults = server_faults(&calls, &gaps);
    assert_eq!(faults.len(), 2, "{faults:?}");
    assert!(faults[0].starts_with("app.rs quick calls the server's window_record,"), "{faults:?}");
    assert!(faults[1].starts_with("recorder.rs keep does capture_last's work"), "{faults:?}");
}

/// Until the window has a palette, a row that leans on it is one pinned here. Seen failing with a
/// new looper action on the palette in the server's own manifest.
#[test]
fn a_new_row_cannot_lean_on_a_palette_that_is_not_there() {
    assert!(!has_palette(&window_files()), "the window has its palette: take PALETTE_ROWS, palette_faults and this test out");
    assert_eq!(palette_faults(MANIFEST), Vec::<String>::new());
    let planted = Capability { tool: "looper", part: Part::Action("halve"), window: Window::Palette, cli: Cli::Call };
    let faults = palette_faults(&[MANIFEST, &[planted]].concat());
    assert!(faults.len() == 1 && faults[0].starts_with("looper action halve says Palette"), "{faults:?}");
    let faults = palette_faults(&MANIFEST[1..]);
    assert_eq!(faults, ["get_synth_status_and_patch no longer says Palette, so take it out of PALETTE_ROWS"]);
}

/// A tool wired in part keeps its gap, which names what is left; a call in a comment, a string or
/// a test wires nothing. Seen failing with the check made per tool, and with comments left in.
#[test]
fn each_action_needs_a_call_of_its_own() {
    let part = |part| Capability { tool: "perform", part, window: Window::Bespoke("a button"), cli: Cli::Call };
    let one = Capability { tool: "keep", ..part(Part::Whole) };
    let rows = [part(Part::Action("start")), part(Part::Action("clip")), part(Part::Kind("clip")), part(Part::Kind("mode")), one];
    let left = |src: &str| unwired(&rows, &window(src)).join("; ").replace("window_rewiring: ", "").replace(" is not called through invoke", "");
    let none = "keep (a button); perform (start, clip, clip, mode)";
    assert_eq!(left(""), none);
    assert_eq!(left("self.invoke(\"perform\", \"start\", args);"), "keep (a button); perform (clip, clip, mode)");
    assert_eq!(left("invoke(\n    \"perform\",\n    \"start\", // why\n    \"clip\",\n);\ninvoke(\"keep\", args);"), "perform (clip, mode)");
    assert_eq!(left("invoke(\"perform\", action);"), none, "a value that is no literal is not seen");
    for nothing in [
        "// Later: invoke(\"perform\", \"start\").",
        "/* invoke(\"keep\") */",
        "let s = r#\"invoke(\"keep\")\"#;",
        "#[cfg(test)]\nfn t() { invoke(\"keep\") }",
        "#[test]\nfn t() { invoke(\"keep\") }",
        "reinvoke(\"keep\");",
    ] {
        assert_eq!(left(nothing), none, "{nothing}");
    }
}
