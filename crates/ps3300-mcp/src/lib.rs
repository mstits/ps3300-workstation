//! MCP interface for the Korg PS-3300 FS: the tools, each with a row in
//! `capabilities` saying how the window and the command line reach it (the
//! oldest in `server`; the front panel's own controls in `panel_tools`, the voice tools
//! in `voice_tools`, the closed-loop search in `search_tools` over `search`,
//! verify_cords in `cord_tools`, export_gesture in `export_tools`,
//! hold_beating_drone in `beat_tools`, hold_beat_clocks in `beat_clock_tools`
//! over `ps3300_core::beat_clocks`, explore_modulation in `modulation_tools`,
//! run_policy, update_policy and replay_voice in `policy_tools` over
//! `ps3300_core::policy`, rate_sound and query_atlas in `atlas_tools` over
//! `ps3300_core::atlas`, explore_region in `region_tools`, record_session and
//! replay_session in `session_tools`, render_take in `take_tools`, listen in `listen_tools` and
//! learn_character in `character_tools` over `ps3300_core::learned`; the
//! tests count them from the server's own list), nine resources (the acoustic guide,
//! the unit's capabilities, the latest calibration, the live patch, which a
//! client can subscribe to, the measured control curves, the governor, the
//! taste atlas, the program slots read and the saved takes) and three take
//! templates, in `resources`, five prompts, in `prompts`, the lease and
//! governor that bound what agents may play, background jobs, the Streamable
//! HTTP endpoint and the stdio bridge.

/// The program's own name: the window's title, the name beside its mark and the title the MCP
/// server gives. "Korg PS-3300 FS" is the synth it works with.
pub const APP_NAME: &str = "PS-3300 Workstation";

/// Said wherever the window gives its own name and version.
pub const NOT_KORG: &str = "Not made or endorsed by Korg.";

/// The binary's source identity. Build numbers are assigned separately at installation.
pub const BUILD_VERSION: &str = env!("PS3300_SOURCE_VERSION");

pub mod atlas_tools;
pub mod beat_clock_tools;
pub mod capabilities;
pub mod beat_tools;
pub mod character_tools;
pub mod clock;
pub mod cord_tools;
pub mod export_tools;
pub mod governor;
mod hand_hold;
pub mod heard;
pub mod http;
pub mod idempotency;
mod input_files;
pub mod jobs;
pub mod keep_tools;
pub mod knowledge;
pub mod listen_tools;
pub mod loop_tools;
mod made_from;
mod meant_input;
pub mod measure;
pub mod mic_echo;
pub mod modulation_tools;
pub mod operations;
pub mod panel_tools;
pub mod performance_tools;
pub mod plan_tools;
pub mod played_sound;
pub mod poison;
pub mod policy_tools;
pub mod prompts;
pub mod region_tools;
pub mod resources;
pub mod retention;
pub mod scene_tools;
pub mod search;
pub mod search_tools;
pub mod send_log_file;
pub mod idea;
pub mod server;
pub mod session_tools;
pub mod settings_tools;
mod shown;
pub mod stdio;
pub mod swarm_tools;
pub mod take_tools;
pub mod tuning_character_tools;
#[cfg(test)]
mod demo;
#[cfg(test)]
mod rehearsal;
#[cfg(test)]
mod test_log;
mod voice_gate;
pub mod voice_map;
pub mod voice_tools;
pub mod window_record;

pub use server::{Ps3300McpServer, RECORDING_TOOLS};
